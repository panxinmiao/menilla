//! One real same-world boundary and its canceled outstanding adjacent demand.
use super::*;
use crate::runtime::camera::CameraCollision;
use menilla_movement::{BodyAudience, BodyGeometry, BodyShape, Capsule};

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; real GO WMO source retirement, no socket/account"]
fn installed_go_wmo_source_lease_survives_retirement_and_cached_recreation() {
    use crate::presentation::actors::{ActorChange, ActorInput};
    use benilla_protocol::{EntityKind, ObjectFields};
    let data = std::env::var_os("MYTH_WOW_DATA")
        .map(PathBuf::from)
        .or_else(benilla_formats::wow_data)
        .expect("set MYTH_WOW_DATA");
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let mut view = WorldView::load_client_at(
        &mut engine,
        ViewOptions {
            data,
            ..Default::default()
        },
        100.,
    )
    .unwrap();
    let catalog = benilla_formats::load_gameobject_catalog(&mut view.chain).unwrap();
    let mut candidates = catalog
        .iter()
        .filter(|(_, path)| path.to_ascii_lowercase().ends_with(".wmo"))
        .filter(|(_, path)| !view.wmo_sources.contains_key(&path.to_ascii_lowercase()))
        .map(|(display, path)| (display, path.to_owned()))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(display, _)| *display);
    let (display, path) = candidates
        .into_iter()
        .find(|(_, path)| {
            menilla_assets::scene::PreparedWmo::read_permissive(&mut view.chain, path)
                .is_ok_and(|source| !source.physical.is_empty() && !source.camera.is_empty())
        })
        .expect("installed GO WMO with actual physical and camera faces outside the static residency");
    let raw_key = path.to_ascii_lowercase();
    let guid = 0xf110_0000_0000_0043;
    let fields = ObjectFields::from_pairs(&[(2, 0x21), (4, 1f32.to_bits()), (8, display), (14, 1)]);
    let mut at = view.options.anchor_wow;
    at[2] += 200.;
    let create = |view: &mut WorldView, engine: &mut Engine| {
        view.observe_client_actor(
            engine,
            ActorInput {
                guid,
                kind: EntityKind::GameObject,
                fields: &fields,
                position_wow: at,
                orientation: 0.,
            },
            ActorChange::Create,
        )
        .unwrap();
        assert!(view.client_actor_root(guid).is_some());
    };
    create(&mut view, &mut engine);
    let model_key = view.client_actors.actors[&guid].model_key.clone().unwrap();
    assert_ne!(model_key, raw_key);
    assert!(view.wmo_sources.contains_key(&raw_key));
    assert!(!view.client_pick_ready());
    engine.update(0.);
    let first = collision_snapshot(&mut view, &engine);
    assert!(view.client_pick_ready());
    assert!(view.collision_models.contains_key(&raw_key));
    let mut stream = ClientWorldStream::new(&view);
    let collect = |stream: &mut ClientWorldStream, view: &mut WorldView| {
        for _ in 0..20 {
            if stream.collect.is_empty() {
                return;
            }
            stream.collect_unused(view, Instant::now()).unwrap();
        }
        assert!(stream.collect.is_empty(), "actual retirement queue must process the source keys");
    };
    stream.collect.extend([model_key.clone(), raw_key.clone()]);
    collect(&mut stream, &mut view);
    assert!(view.models.contains_key(&model_key));
    assert!(view.wmo_sources.contains_key(&raw_key), "a live GO holds its raw WMO source as well as its display key");
    assert!(view.remove_client_actor(&mut engine, guid));
    view.client_collision_geometry(&engine).unwrap();
    stream.collect.extend([model_key.clone(), raw_key.clone()]);
    collect(&mut stream, &mut view);
    assert!(!view.models.contains_key(&model_key));
    assert!(!view.wmo_sources.contains_key(&raw_key));
    assert!(view.collision_models.contains_key(&raw_key), "the retained physical cache reproduces the live failure branch");
    // The completed actor preparation remains cached after source retirement.
    // Its next actual visual attachment must re-seat camera and physical faces
    // before the new collision epoch can be published, even with an old hull.
    create(&mut view, &mut engine);
    assert!(view.wmo_sources.contains_key(&raw_key));
    assert!(!view.client_pick_ready());
    engine.update(0.);
    let recreated = collision_snapshot(&mut view, &engine);
    recreated.same_as(&first, "GO WMO cached reattachment after actual source retirement");
    assert!(view.client_pick_ready());
    eprintln!("[go-wmo-source-lease] {}", serde_json::json!({"display":display,"source":path,
        "live_source_retained":true,"unused_source_retired":true,"old_physical_hull_retained":true,
        "cached_visual_and_camera_republished_together":true,"body_camera_queries_equal":true}));
    view.unload(&mut engine);
}

struct RenderInputs {
    frame: Vec<u8>,
    probes: Vec<u8>,
    environment: serde_json::Value,
    camera: [u32; 16],
    skeletons: Vec<Vec<[u32; 16]>>,
    source_order: Vec<(String, bool)>,
    source_order_nodes: Vec<String>,
    liquid_definition: Option<Arc<Vec<u8>>>,
    liquid_identity: serde_json::Value,
    ordinary_candidates: Vec<serde_json::Value>,
    effects_stats: serde_json::Value,
    effects_frames: serde_json::Value,
    remaining_scene: super::super::tests::Payload,
}
fn effect_frame(frame: &menilla_assets::effects::FxFrame) -> serde_json::Value {
    serde_json::json!(frame.batches.iter().map(|batch|serde_json::json!({
        "owner_sort":batch.owner_sort_key.map(f32::to_bits),"texture":batch.texture,"blend":format!("{:?}",batch.blend),
        "depth_write":batch.depth_write,"depth_test":batch.depth_test,"two_sided":batch.two_sided,
        "wrap_u":batch.wrap_u,"wrap_v":batch.wrap_v,"depth_bias":batch.depth_bias,
        "vertices":batch.vertices.iter().map(|vertex|vertex.position.into_iter().chain(vertex.uv).chain(vertex.color).map(f32::to_bits).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "indices":batch.indices,"lighting":batch.lighting.as_ref().map(|light|serde_json::json!({
            "rows":light.rows.map(|row|row.map(f32::to_bits)),"normals":light.normals.iter().map(|row|row.map(f32::to_bits)).collect::<Vec<_>>(),
            "points":light.points.iter().map(|row|row.map(f32::to_bits)).collect::<Vec<_>>(),"texture1":light.texture1,"sampler1":light.sampler1}))
    })).collect::<Vec<_>>())
}
fn render_inputs(view: &WorldView, engine: &Engine) -> RenderInputs {
    let bindings = view.lights.bindings();
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let atmosphere = view.atmosphere.as_ref().unwrap();
    let (liquid_root, liquid_surfaces, source_order) = atmosphere.residency_draw_nodes();
    let mut symbols = BTreeMap::new();
    let mut roots = view
        .tiles
        .iter()
        .map(|(tile, value)| (format!("terrain/{}/{}", tile.0, tile.1), value.root))
        .collect::<Vec<_>>();
    roots.extend(
        view.placements
            .iter()
            .map(|(id, value)| (format!("placement/{}/{}", id.0, id.1), value.root)),
    );
    roots.push(("liquid".into(), liquid_root));
    let mut pending = roots;
    while let Some((path, node)) = pending.pop() {
        symbols.insert(
            node,
            format!("{path}:{}", scene.name(node).unwrap_or("unnamed")),
        );
        if let Some(value) = scene.node(node) {
            for (i, &child) in value.children().iter().enumerate() {
                pending.push((format!("{path}/{i}"), child));
            }
        }
    }
    let symbol = |node| {
        symbols
            .get(&node)
            .cloned()
            .unwrap_or_else(|| format!("other:{}:{node:?}", scene.name(node).unwrap_or("unnamed")))
    };
    let source_nodes = source_order
        .iter()
        .map(|(node, _)| *node)
        .collect::<BTreeSet<_>>();
    let mut ordinary_candidates = Vec::new();
    for (node, value) in &scene.nodes {
        if source_nodes.contains(&node) {
            continue;
        }
        let Some(mesh) = scene.mesh(node) else {
            continue;
        };
        let Some(material) = engine.assets.materials.get(mesh.material) else {
            continue;
        };
        if material.settings().alpha_mode != myth::resources::material::AlphaMode::Blend {
            continue;
        }
        ordinary_candidates.push((node,serde_json::json!({"source":symbol(node),"node":format!("{node:?}"),
            "material":format!("{:?}",mesh.material),"shader":material.as_renderable().shader_name(),
            "visible":value.visible,"mesh_visible":mesh.visible,
            "world":scene.world_transform(node).map(|world|Mat4::from(world).to_cols_array().map(f32::to_bits))})));
    }
    ordinary_candidates.sort_by_key(|(node, _)| *node);
    RenderInputs {
        frame: bindings.frame.snapshot().bytes().to_vec(),
        probes: bindings.probes.snapshot().bytes().to_vec(),
        environment: view.environment_publication_diagnostics(engine).unwrap(),
        camera: Mat4::from(scene.world_transform(view.camera_node()).unwrap())
            .to_cols_array()
            .map(f32::to_bits),
        skeletons: scene
            .skeleton_pool
            .iter()
            .map(|(_, skeleton)| {
                skeleton
                    .joint_matrices
                    .read()
                    .iter()
                    .map(|matrix| matrix.to_cols_array().map(f32::to_bits))
                    .collect()
            })
            .collect(),
        source_order: source_order
            .iter()
            .map(|(node, prime)| (symbol(*node), *prime))
            .collect(),
        source_order_nodes: source_order
            .iter()
            .map(|(node, _)| format!("{node:?}"))
            .collect(),
        liquid_definition: atmosphere.residency_liquid_definition(),
        liquid_identity: serde_json::json!({"root":format!("{liquid_root:?}"),"surfaces":liquid_surfaces.iter()
            .map(|(node,material)|[format!("{node:?}"),format!("{material:?}")]).collect::<Vec<_>>()}),
        ordinary_candidates: ordinary_candidates
            .into_iter()
            .map(|(_, value)| value)
            .collect(),
        effects_stats: view.effects.stats(),
        effects_frames: serde_json::json!({"near":effect_frame(view.effects.frame()),"far":effect_frame(view.effects.far_frame())}),
        remaining_scene: super::super::tests::remaining_scene_payload(view, engine),
    }
}
fn input_difference(expected: &RenderInputs, actual: &RenderInputs) -> serde_json::Value {
    fn first_value(
        a: &serde_json::Value,
        b: &serde_json::Value,
        path: String,
    ) -> Option<serde_json::Value> {
        if a == b {
            return None;
        }
        match (a, b) {
            (serde_json::Value::Array(a), serde_json::Value::Array(b)) => {
                for (i, (a, b)) in a.iter().zip(b).enumerate() {
                    if let Some(difference) = first_value(a, b, format!("{path}/{i}")) {
                        return Some(difference);
                    }
                }
                Some(serde_json::json!({"path":path,"array_lengths":[a.len(),b.len()]}))
            }
            (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
                for (key, a) in a {
                    if let Some(difference) = first_value(
                        a,
                        b.get(key).unwrap_or(&serde_json::Value::Null),
                        format!("{path}/{key}"),
                    ) {
                        return Some(difference);
                    }
                }
                Some(serde_json::json!({"path":path,"object_key_counts":[a.len(),b.len()]}))
            }
            _ => Some(
                serde_json::json!({"path":path,"expected":a.to_string().chars().take(256).collect::<String>(),"actual":b.to_string().chars().take(256).collect::<String>()}),
            ),
        }
    }
    let words = |a: &[u8], b: &[u8]| {
        a.chunks_exact(4).zip(b.chunks_exact(4)).enumerate().filter_map(|(i,(a,b))| {
        let (a,b)=(u32::from_le_bytes(a.try_into().unwrap()),u32::from_le_bytes(b.try_into().unwrap()));
        (a!=b).then(||serde_json::json!({"offset":i*4,"row":i/4,"lane":i%4,
            "expected_bits":a,"actual_bits":b,"expected_float":f32::from_bits(a).is_finite().then_some(f32::from_bits(a)),
            "actual_float":f32::from_bits(b).is_finite().then_some(f32::from_bits(b))}))
    }).take(16).collect::<Vec<_>>()
    };
    let order_difference = expected
        .source_order
        .iter()
        .zip(&actual.source_order)
        .position(|(a, b)| a != b)
        .or_else(|| {
            (expected.source_order.len() != actual.source_order.len())
                .then_some(expected.source_order.len().min(actual.source_order.len()))
        });
    let order_neighborhood = |values: &[(String, bool)]| {
        order_difference.map(|i| values[i.saturating_sub(2)..values.len().min(i + 3)].to_vec())
    };
    let fx_counters = |value: &serde_json::Value| {
        serde_json::json!({"hosts":value["hosts"],"models":value["models"],"live_particles":value["live_particles"],
        "ribbon_edges":value["ribbon_edges"],"births":value["births"],"emission_deferred":value["emission_deferred"],"draw_batches":value["draw_batches"],
        "near_vertices":value["gpu"]["vertices"],"near_triangles":value["gpu"]["triangles"],"near_draws":value["gpu"]["draws"],
        "near_textures":value["gpu"]["textures"],"near_textures_uploaded":value["gpu"]["textures_uploaded"],
        "far_vertices":value["far_gpu"]["vertices"],"far_triangles":value["far_gpu"]["triangles"],"far_draws":value["far_gpu"]["draws"],
        "far_textures":value["far_gpu"]["textures"],"far_textures_uploaded":value["far_gpu"]["textures_uploaded"]})
    };
    serde_json::json!({"light_frame_equal":expected.frame==actual.frame,"light_frame_first_words":words(&expected.frame,&actual.frame),
        "probe_bytes_equal":expected.probes==actual.probes,"probe_first_words":words(&expected.probes,&actual.probes),
        "camera_equal":expected.camera==actual.camera,"expected_camera":expected.camera,"actual_camera":actual.camera,
        "skeleton_pose_equal":expected.skeletons==actual.skeletons,"skeleton_counts":[expected.skeletons.len(),actual.skeletons.len()],
        "environment_equal":expected.environment==actual.environment,
        "first_environment_difference":first_value(&expected.environment,&actual.environment,"environment".into()),
        "liquid_definition_equal":expected.liquid_definition==actual.liquid_definition,
        "liquid_definition_bytes":[expected.liquid_definition.as_ref().map(|d|d.len()),actual.liquid_definition.as_ref().map(|d|d.len())],
        "liquid_identity_equal":expected.liquid_identity==actual.liquid_identity,
        "first_liquid_identity_difference":first_value(&expected.liquid_identity,&actual.liquid_identity,"liquid_identity".into()),
        "source_order_equal":expected.source_order==actual.source_order,"source_order_counts":[expected.source_order.len(),actual.source_order.len()],
        "source_order_node_identity_equal":expected.source_order_nodes==actual.source_order_nodes,
        "first_source_order_difference":order_difference,"expected_source_order_neighborhood":order_neighborhood(&expected.source_order),
        "actual_source_order_neighborhood":order_neighborhood(&actual.source_order),
        "ordinary_candidate_order_scope":"scene Blend candidates outside source M2 cohort, sorted by node handle; not an accepted GPU draw queue",
        "ordinary_candidate_counts":[expected.ordinary_candidates.len(),actual.ordinary_candidates.len()],
        "ordinary_candidate_node_order_equal":expected.ordinary_candidates==actual.ordinary_candidates,
        "first_ordinary_candidate_difference":first_value(&serde_json::json!(expected.ordinary_candidates),&serde_json::json!(actual.ordinary_candidates),"ordinary_candidates".into()),
        "effect_frame_payload_equal":expected.effects_frames==actual.effects_frames,
        "first_effect_frame_difference":first_value(&expected.effects_frames,&actual.effects_frames,"effects_frame".into()),
        "expected_effect_counters":fx_counters(&expected.effects_stats),"actual_effect_counters":fx_counters(&actual.effects_stats),
        "first_effect_stats_difference":first_value(&expected.effects_stats,&actual.effects_stats,"effects_stats".into()),
        "remaining_scene_full_payload_equal":expected.remaining_scene==actual.remaining_scene,
        "remaining_scene_difference":(expected.remaining_scene!=actual.remaining_scene).then(||expected.remaining_scene.first_difference(&actual.remaining_scene))})
}
fn same_pixels(
    expected: &[u8],
    actual: &[u8],
    size: (u32, u32),
    label: &str,
    expected_inputs: &RenderInputs,
    actual_inputs: &RenderInputs,
) {
    if expected == actual && expected_inputs.remaining_scene == actual_inputs.remaining_scene {
        return;
    }
    let mut changed = 0usize;
    let mut max = 0u8;
    let mut sum = 0u64;
    let mut bounds = [size.0, size.1, 0, 0];
    for (i, (a, b)) in expected
        .chunks_exact(4)
        .zip(actual.chunks_exact(4))
        .enumerate()
    {
        let mut different = false;
        for (&a, &b) in a.iter().zip(b) {
            let difference = a.abs_diff(b);
            max = max.max(difference);
            sum += u64::from(difference);
            different |= difference != 0;
        }
        if different {
            changed += 1;
            let x = i as u32 % size.0;
            let y = i as u32 / size.0;
            bounds[0] = bounds[0].min(x);
            bounds[1] = bounds[1].min(y);
            bounds[2] = bounds[2].max(x);
            bounds[3] = bounds[3].max(y);
        }
    }
    eprintln!(
        "[stream-pixel-difference] {}",
        serde_json::json!({"label":label,"byte_lengths":[expected.len(),actual.len()],
        "changed_pixels":changed,"max_channel_difference":max,"mean_channel_difference":sum as f64/expected.len().max(1) as f64,
        "bounds":bounds,"render_inputs":input_difference(expected_inputs,actual_inputs)})
    );
    if let Some(folder) = std::env::var_os("MENILLA_STREAM_PIXEL_EVIDENCE") {
        let folder = PathBuf::from(folder);
        std::fs::create_dir_all(&folder).unwrap();
        for (name, pixels) in [("expected", expected), ("actual", actual)] {
            let mut ppm = format!("P6\n{} {}\n255\n", size.0, size.1).into_bytes();
            ppm.extend(
                pixels
                    .chunks_exact(4)
                    .flat_map(|pixel| pixel[..3].iter().copied()),
            );
            std::fs::write(folder.join(format!("{label}-{name}.ppm")), ppm).unwrap();
        }
    }
    assert!(
        expected_inputs.remaining_scene == actual_inputs.remaining_scene,
        "{label}: complete liquid/sky/remaining-scene resource payload differs"
    );
    assert!(
        expected == actual,
        "{label}: fixed-clock GPU pixels differ ({changed} pixels; max channel {max})"
    );
}

struct CollisionSnapshot {
    geometry: BodyGeometry,
    fingerprint: u64,
    camera_counts: [usize; 3],
    queries: Vec<serde_json::Value>,
}
impl CollisionSnapshot {
    fn same_as(&self, expected: &Self, context: &str) {
        assert!(
            self.geometry == expected.geometry,
            "{context}: authored collision shapes, source IDs, audiences, liquids or residency differ"
        );
        assert_eq!(
            self.fingerprint, expected.fingerprint,
            "{context}: prepared body fingerprint"
        );
        assert_eq!(
            self.camera_counts, expected.camera_counts,
            "{context}: physical camera/body/water face counts"
        );
        assert_eq!(
            self.queries, expected.queries,
            "{context}: actual prepared body/camera/down queries"
        );
    }
}

/// Read the real prepared query owners after publication. Probe positions come
/// from authored terrain/WMO/M2 geometry, spread over each resident audience.
fn collision_snapshot(view: &mut WorldView, engine: &Engine) -> CollisionSnapshot {
    let geometry = view.client_collision_geometry(engine).unwrap();
    let body = view.client_prepared_body_world().unwrap();
    let camera = view.client_camera_collision(engine).unwrap();
    let ground = view.client_ground_query().unwrap();
    let bits = |point: [f32; 3]| point.map(f32::to_bits);
    let mut points = Vec::new();
    for audience in [
        BodyAudience::Terrain,
        BodyAudience::WmoWalk,
        BodyAudience::M2,
    ] {
        let meshes: Vec<_> = geometry
            .meshes
            .iter()
            .filter(|mesh| mesh.audience == audience)
            .collect();
        let count = meshes.len().min(4);
        for i in 0..count {
            let mesh = meshes[if count == 1 {
                0
            } else {
                i * (meshes.len() - 1) / (count - 1)
            }];
            let point = match &mesh.shape {
                BodyShape::Triangles(triangles) => triangles
                    .iter()
                    .find(|triangle| {
                        let [a, b, c] = triangle.map(Vec3::from);
                        (b - a).cross(c - a).y > 0.001
                    })
                    .or_else(|| triangles.first())
                    .map(|triangle| triangle.iter().copied().map(Vec3::from).sum::<Vec3>() / 3.),
                BodyShape::ConvexHull(points) => (!points.is_empty()).then(|| {
                    points.iter().copied().map(Vec3::from).sum::<Vec3>() / points.len() as f32
                }),
            };
            if let Some(point) = point {
                points.push((mesh.source_id, point));
            }
        }
    }
    let mut queries = Vec::new();
    for (source_id, center) in points {
        for (from, movement) in [
            (center + Vec3::Y * 10., Vec3::NEG_Y * 20.),
            (center + Vec3::X * 10. + Vec3::Y, Vec3::NEG_X * 20.),
        ] {
            let hit = body.cast_mover(
                &Capsule::player(),
                menilla_movement::Vec3::from_array(from.to_array()),
                menilla_movement::Vec3::from_array(movement.to_array()),
                0.01,
            );
            let body_hit = hit.map(|hit| {
                serde_json::json!({
                "source_id":hit.entity,"distance":hit.distance.to_bits(),
                "collision_distance":hit.collision_distance.to_bits(),
                "point1":bits(hit.point1.to_array()),"point2":bits(hit.point2.to_array()),
                "normal1":bits(hit.normal1.to_array()),"normal2":bits(hit.normal2.to_array()),
                "face_normal":bits(hit.face_normal.to_array())})
            });
            let absolute = from + view.origin;
            queries.push(serde_json::json!({"probe_source":source_id,"from":bits(from.to_array()),
                "movement":bits(movement.to_array()),"body":body_hit,
                "camera":camera.cast_camera(from,movement,false).map(f32::to_bits),
                "camera_with_water":camera.cast_camera(from,movement,true).map(f32::to_bits),
                "mouse_world":camera.ray_pick(from,movement.normalize(),movement.length()).map(f32::to_bits),
                "ground":ground.cast_hit(absolute,30.).map(|hit|(hit.height.to_bits(),bits(hit.normal.to_array()))),
                "outdoors":ground.entity_outdoors(absolute)}));
        }
    }
    assert!(
        queries.iter().any(|query| !query["body"].is_null()),
        "authored prepared walking probes must hit actual geometry"
    );
    assert!(
        queries.iter().any(|query| !query["camera"].is_null()),
        "authored camera probes must hit actual geometry"
    );
    assert!(
        queries.iter().any(|query| !query["ground"].is_null()),
        "authored down queries must hit actual geometry"
    );
    CollisionSnapshot {
        geometry,
        fingerprint: body.fingerprint(),
        camera_counts: camera.counts,
        queries,
    }
}

/// The same installed physical barrel used by the existing GO cache fixture;
/// one actor checks that a new static base still accepts the canonical overlay.
fn overlay_source(data: &std::path::Path) -> (u32, String) {
    let mut chain = Chain::open(data).unwrap();
    let catalog = benilla_formats::load_gameobject_catalog(&mut chain).unwrap();
    let mut candidates = catalog
        .iter()
        .filter(|(_, path)| path.to_ascii_lowercase().contains("barrel"))
        .map(|(id, path)| (id, path.to_owned()))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(id, _)| *id);
    candidates
        .into_iter()
        .find(|(_, path)| {
            benilla_formats::load_m2_collision_hull(&mut chain, path)
                .is_ok_and(|mesh| !mesh.is_empty())
        })
        .expect("installed barrel with real physical hull")
}
fn add_overlay(view: &mut WorldView, engine: &mut Engine, at: [f32; 3], display: u32) {
    use crate::presentation::actors::{ActorChange, ActorInput};
    let fields = benilla_protocol::ObjectFields::from_pairs(&[
        (2, 0x21),
        (4, 1f32.to_bits()),
        (8, display),
        (14, 1),
    ]);
    let mut at = at;
    at[2] += 200.;
    view.observe_client_actor(
        engine,
        ActorInput {
            guid: 0xf110_0000_0000_7f17,
            kind: benilla_protocol::EntityKind::GameObject,
            fields: &fields,
            position_wow: at,
            orientation: 0.,
        },
        ActorChange::Create,
    )
    .unwrap();
}

const CLOCK: f64 = 123.25;
fn options() -> ViewOptions {
    ViewOptions {
        data: std::env::var_os("MYTH_WOW_DATA")
            .map(PathBuf::from)
            .or_else(benilla_formats::wow_data)
            .expect("installed read-only MYTH_WOW_DATA"),
        ..Default::default()
    }
}
fn initial(engine: &mut Engine) -> WorldView {
    let (mut view, mut load) = WorldView::begin_client_load_at(engine, options(), CLOCK).unwrap();
    let deadline = Instant::now() + Duration::from_secs(180);
    while load.finishing != 3 {
        // Expose the actual first-light boundary without changing source
        // request/attachment order or the full-payload parity oracle below.
        assert!(!load.tick_budget(engine, &mut view, Duration::ZERO).unwrap());
        assert!(
            Instant::now() < deadline,
            "initial source load did not reach first light"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // The source accepts NaN (0e5000). Publish the actual source frame while
    // preserving its window conversion and the previous finite GPU config.
    view.set_client_farclip(f32::NAN).unwrap();
    assert!(view.client_window_farclip.is_nan());
    assert_eq!(view.source_window(options().anchor_wow).unwrap().outer, 8);
    assert_eq!(view.source_config.farclip, 350.);
    assert!(!load.tick_budget(engine, &mut view, Duration::ZERO).unwrap());
    assert_eq!(load.finishing, 4);
    assert_eq!(view.last_light.as_ref().unwrap().farclip, 350.);
    assert!(view.residency_diagnostics()["farclip_nonfinite"] == true);
    view.set_client_farclip(350.).unwrap();
    assert_eq!(view.source_window(options().anchor_wow).unwrap().outer, 13);
    while !load.tick(engine, &mut view).unwrap() {
        assert!(
            Instant::now() < deadline,
            "initial source load did not settle"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // A live CVar can expand while the initial job finishes. A fresh stream
    // must derive completion from actual residency, not an assumed old plan.
    view.set_client_farclip(777.).unwrap();
    assert!(view
        .wanted_tiles(options().anchor_wow)
        .iter()
        .any(|tile| !view.tiles.contains_key(tile) && !view.failed_tiles.contains(tile)));
    assert!(!ClientWorldStream::new(&view).progress.complete);
    view.set_client_farclip(350.).unwrap();
    view.client_collision_geometry(engine).unwrap();
    view
}
fn settle(view: &mut WorldView, engine: &mut Engine, at: [f32; 3]) {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        view.update(engine, 0.).unwrap();
        engine.update(0.);
        if view
            .stream_load_progress()
            .is_none_or(|progress| progress.complete)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "live source stream did not settle"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    view.client_collision_geometry(engine).unwrap();
    view.client_camera_collision(engine).unwrap();
    let mut eye = at;
    eye[2] += 18.;
    view.set_client_camera(engine, eye, Quat::from_euler(EulerRot::YXZ, 0., -0.35, 0.))
        .unwrap();
    // WDL has its own authored ring and eight-tiles-per-frame publisher. A
    // fixed clock does not complete that resource debt; wait on its real input.
    let local_eye = menilla_assets::wow_to_myth(eye) - view.origin;
    let atmosphere = view.atmosphere.as_ref().unwrap();
    let pending_before = atmosphere.pending_horizon_tiles(local_eye, view.origin);
    let loaded_before = atmosphere.audit()["wdl_tiles"].as_u64().unwrap();
    let mut horizon_frames = 0usize;
    loop {
        view.update(engine, 0.).unwrap();
        engine.update(0.);
        horizon_frames += 1;
        if view
            .atmosphere
            .as_ref()
            .unwrap()
            .pending_horizon_tiles(local_eye, view.origin)
            == 0
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "authored horizon did not settle at fixed source clock"
        );
    }
    view.prepare_render(engine).unwrap();
    assert_eq!(view.scene_clock.get(), CLOCK);
    eprintln!(
        "[stream-horizon-readiness] {}",
        serde_json::json!({"at":at,"pending_before":pending_before,
        "loaded_before":loaded_before,"pending_after":view.atmosphere.as_ref().unwrap().pending_horizon_tiles(local_eye,view.origin),
        "loaded_after":view.atmosphere.as_ref().unwrap().audit()["wdl_tiles"],"zero_delta_frames":horizon_frames,
        "source_clock":view.scene_clock.get()})
    );
}

fn admit_deferred_probe(
    view: &mut WorldView,
    engine: &mut Engine,
    previous: &super::super::tests::Payload,
    path: &str,
) {
    let components = path.split('/').collect::<Vec<_>>();
    let mut node = match components[0] {
        "placement" => view.placements[&(components[1].parse().unwrap(),components[2].parse().unwrap())].root,
        "terrain" => view.tiles[&(components[1].parse().unwrap(),components[2].parse().unwrap())].root,
        _ => panic!("unknown actual source path {path}"),
    };
    let center = {
        let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
        for component in &components[3..] {
            node = scene.node(node).unwrap().children()[component.parse::<usize>().unwrap()];
        }
        let mesh = scene.mesh(node).unwrap();
        let geometry = engine.assets.geometries.get(mesh.geometry).unwrap();
        scene.world_transform(node).unwrap().transform_point3(Vec3::from(geometry.bounding_box.center()))
    };
    // One real deferred candidate, with bounded near viewpoints; no visibility
    // override, fake gate, source time advance or new residency route.
    for offset in [Vec3::new(0.,0.5,1.5), Vec3::new(1.5,0.5,0.), Vec3::new(0.,0.5,-1.5)] {
        let eye = center + offset;
        let rotation = Quat::from_mat4(&Mat4::look_at_rh(eye,center,Vec3::Y).inverse());
        view.set_client_camera(engine, menilla_assets::myth_to_wow(eye+view.origin), rotation).unwrap();
        view.update(engine, 0.).unwrap();
        engine.update(0.);
        let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
        if !scene.node(node).unwrap().visible || !scene.mesh(node).unwrap().visible { continue; }
        let admitted = super::super::tests::payload(view, engine);
        admitted.assert_first_probe_admission(previous, path);
        let owners = view.rooms.assert_probe_owners(scene, &engine.assets, &view.lights);
        assert!(owners["visible_shader_probe_references"].as_u64().unwrap() > 0);
        // The assertion above observes repaired bytes/real buffer references
        // before this first newly admitted draw is submitted.
        let pixels = super::super::tests::render(view, engine);
        assert!(pixels.chunks_exact(4).any(|pixel|pixel != &pixels[..4]));
        eprintln!("[stream-first-probe-admission] {}", serde_json::json!({"path":path,
            "repaired_before_first_draw":true,"actual_first_draw_readback":true,"owners":owners}));
        return;
    }
    panic!("the actual deferred MODD did not become source-visible: {path}");
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU"]
fn installed_idle_fall_waits_for_the_new_tile_collision_snapshot() {
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let mut view = initial(&mut engine);
    let at = options().anchor_wow;
    settle(&mut view, &mut engine, at);
    let body = view.client_prepared_body_world().unwrap();
    let next = [at[0], at[1] - 2. * benilla_formats::TILE_SIZE, at[2]];
    let tile = benilla_formats::world_to_tile(next[0], next[1]);
    let can_fall = |body: &menilla_movement::BodyWorld, p| body.gather_ready(p, p, 0x102111);
    assert!(can_fall(&body, at));
    assert!(!can_fall(&body, next));
    view.set_client_focus(next).unwrap();
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        view.update(&mut engine, 0.).unwrap();
        engine.update(0.);
        if view.tiles.contains_key(&tile) {
            break;
        }
        assert!(Instant::now() < deadline, "new terrain prefab did not arrive");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!can_fall(&body, next));
    settle(&mut view, &mut engine, next);
    let published = view.client_prepared_body_world().unwrap();
    assert!(can_fall(&published, next));
    assert!(!can_fall(&body, next), "old snapshot still lacks the new hulls");
    view.unload(&mut engine);
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; actual source-window-exterior ADTs"]
fn installed_same_world_boundary_matches_sync_and_invalidated_partial_tile_cannot_revive() {
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let at = options().anchor_wow;
    // The source window already preloads the neighbouring tile. Cross two
    // widths so this existing case still observes real new ingress/cancellation.
    let adjacent = [at[0], at[1] - benilla_formats::TILE_SIZE * 2., at[2]];
    let a = benilla_formats::world_to_tile(at[0], at[1]);
    let b = benilla_formats::world_to_tile(adjacent[0], adjacent[1]);
    assert_eq!((a, b), ((32, 48), (34, 48)));
    let (overlay_display, overlay_path) = overlay_source(&options().data);

    // The synchronous oracle crosses on its existing WorldView; its origin,
    // clock, room water latches and source holders survive the same boundary.
    let mut synchronous = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    // Hidden materials deliberately retain their last visible publication.
    // Match the async route's initial settled/rendered view before comparing
    // their subsequent full raw payloads, not two different view histories.
    settle(&mut synchronous, &mut engine, at);
    let _ = super::super::tests::render(&mut synchronous, &mut engine);
    synchronous.set_client_focus(adjacent).unwrap();
    settle(&mut synchronous, &mut engine, adjacent);
    let expected_pixels = super::super::tests::render(&mut synchronous, &mut engine);
    let expected_inputs = render_inputs(&synchronous, &engine);
    // Both routes must submit equivalent source depth-order draws before
    // comparing their scene payloads and pixel output.
    let expected = super::super::tests::payload(&synchronous, &engine);
    let expected_owners = synchronous.rooms.assert_probe_owners(
        engine.scene_manager.get_scene(synchronous.scene_handle).unwrap(), &engine.assets, &synchronous.lights);
    let expected_ground = synchronous.client_ground_height(adjacent);
    let expected_collision = collision_snapshot(&mut synchronous, &engine);
    add_overlay(&mut synchronous, &mut engine, adjacent, overlay_display);
    let expected_overlay = collision_snapshot(&mut synchronous, &engine);
    assert!(
        expected_overlay.geometry.meshes.len() > expected_collision.geometry.meshes.len(),
        "real GO appends a physical shape"
    );
    synchronous.unload(&mut engine);

    let mut view = initial(&mut engine);
    let scene = view.scene_handle;
    settle(&mut view, &mut engine, at);
    let original_pixels = super::super::tests::render(&mut view, &mut engine);
    let original_inputs = render_inputs(&view, &engine);
    let original = super::super::tests::payload(&view, &engine);
    view.rooms.assert_probe_owners(
        engine.scene_manager.get_scene(view.scene_handle).unwrap(), &engine.assets, &view.lights);
    let original_tiles = view.tiles.keys().copied().collect::<Vec<_>>();
    let expected_initial: BTreeSet<_> = view.wanted_tiles(at).into_iter().collect();
    assert_eq!(
        original_tiles,
        expected_initial.into_iter().collect::<Vec<_>>()
    );
    let original_collision = collision_snapshot(&mut view, &engine);
    let original_holders: BTreeMap<_, _> = view
        .placements
        .iter()
        .map(|(key, p)| (*key, p.holders))
        .collect();
    view.set_client_focus(adjacent).unwrap();
    let deadline = Instant::now() + Duration::from_secs(180);
    // Observe an actual terrain publication while its source placements are
    // still outstanding. Retarget through the normal update entry, without
    // injecting a fabricated message or bypassing the publication budget.
    loop {
        view.update(&mut engine, 0.).unwrap();
        engine.update(0.);
        let partial = view
            .stream_load
            .as_ref()
            .and_then(|stream| stream.job.as_ref())
            .is_some_and(|job| job.touched_tiles.contains(&b) && !job.complete_tiles.contains(&b));
        if partial {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "no outstanding real source-window-exterior tile observed"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let old_generation = view.stream_load_generation();
    let canceled = view
        .stream_load
        .as_ref()
        .unwrap()
        .job
        .as_ref()
        .unwrap()
        .cancel
        .clone();
    view.set_client_focus(at).unwrap();
    let started = Instant::now();
    view.update(&mut engine, 0.).unwrap();
    let cancellation_ms = started.elapsed().as_secs_f64() * 1000.;
    assert!(canceled.load(Ordering::Relaxed));
    assert!(view.stream_load_generation() > old_generation);
    settle(&mut view, &mut engine, at);
    assert_eq!(view.scene_handle, scene);
    assert_eq!(engine.scene_manager.active_handle(), Some(scene));
    assert_eq!(view.tiles.keys().copied().collect::<Vec<_>>(), original_tiles);
    assert_eq!(
        view.placements
            .iter()
            .map(|(key, p)| (*key, p.holders))
            .collect::<BTreeMap<_, _>>(),
        original_holders
    );
    let restored_pixels = super::super::tests::render(&mut view, &mut engine);
    let restored_inputs = render_inputs(&view, &engine);
    let restored_payload = super::super::tests::payload(&view, &engine);
    view.rooms.assert_probe_owners(
        engine.scene_manager.get_scene(view.scene_handle).unwrap(), &engine.assets, &view.lights);
    if original != restored_payload {
        eprintln!(
            "[stream-cancel-payload-difference] {}",
            original.first_difference(&restored_payload)
        );
    }
    assert!(
        original == restored_payload,
        "canceled tile changed actual resident CPU source payload"
    );
    collision_snapshot(&mut view, &engine).same_as(
        &original_collision,
        "canceled tile retains actual collision authority",
    );
    same_pixels(
        &original_pixels,
        &restored_pixels,
        engine.size(),
        "cancel",
        &original_inputs,
        &restored_inputs,
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while Arc::strong_count(&canceled) > 1 {
        assert!(
            Instant::now() < deadline,
            "invalidated worker did not exit its bounded source send"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!view.tiles.contains_key(&b));

    view.set_client_focus(adjacent).unwrap();
    settle(&mut view, &mut engine, adjacent);
    assert_eq!(view.scene_handle, scene);
    assert!(view.tiles.contains_key(&b));
    assert!(view
        .wanted_tiles(adjacent)
        .iter()
        .all(|tile| view.tiles.contains_key(tile) || view.failed_tiles.contains(tile)));
    assert!(view.tiles.keys().all(|&tile| view.keeps_tile(adjacent, tile)));
    let actual_pixels = super::super::tests::render(&mut view, &mut engine);
    let actual_inputs = render_inputs(&view, &engine);
    let actual_payload = super::super::tests::payload(&view, &engine);
    let actual_owners = view.rooms.assert_probe_owners(
        engine.scene_manager.get_scene(view.scene_handle).unwrap(), &engine.assets, &view.lights);
    if expected != actual_payload {
        eprintln!(
            "[stream-boundary-payload-difference] {}",
            expected.first_difference(&actual_payload)
        );
    }
    same_pixels(
        &expected_pixels,
        &actual_pixels,
        engine.size(),
        "boundary",
        &expected_inputs,
        &actual_inputs,
    );
    eprintln!("[stream-boundary-pixels] exact fixed-clock equality passed");
    let shader_comparison = expected.assert_effective_shader_eq(&actual_payload);
    eprintln!("[stream-boundary-shader-lighting] {}", serde_json::json!({
        "comparison":shader_comparison,"expected_owners":expected_owners,"actual_owners":actual_owners}));
    assert_eq!(expected_ground, view.client_ground_height(adjacent));
    let actual_collision = collision_snapshot(&mut view, &engine);
    actual_collision.same_as(&expected_collision, "accepted adjacent static base");
    assert!(view.client_load_facts().presentable);
    let static_epoch = view.client_static_collision_revision();
    let static_builds = view.client_collision_stats().static_body_builds;
    add_overlay(&mut view, &mut engine, adjacent, overlay_display);
    let actual_overlay = collision_snapshot(&mut view, &engine);
    actual_overlay.same_as(
        &expected_overlay,
        "GO overlay on accepted adjacent static base",
    );
    assert_eq!(
        view.client_static_collision_revision(),
        static_epoch,
        "GO overlay keeps static authority"
    );
    assert_eq!(
        view.client_collision_stats().static_body_builds,
        static_builds,
        "GO overlay must not rebuild static BVHs"
    );
    let overlay_source_id = actual_overlay.geometry.meshes.last().unwrap().source_id;
    assert!(
        actual_overlay
            .queries
            .iter()
            .any(|query| query["body"]["source_id"].as_u64() == Some(overlay_source_id)),
        "actual high GO must block a physical query"
    );
    eprintln!(
        "[world-stream-boundary] {}",
        serde_json::json!({
            "from":a,"to":b,"same_scene":true,"generation":view.stream_load_generation(),
            "cancellation_ms":cancellation_ms,"stream":view.stream_load_progress(),
            "source_clock":view.seconds,"cpu_payload_equal":true,"gpu_pixels_equal":true,
            "collision_geometry_source_ids_equal":true,"static_collision_queries":actual_collision.queries.len(),
            "camera_face_counts":actual_collision.camera_counts,"overlay_queries":actual_overlay.queries.len(),
            "overlay_source":overlay_path,"overlay_display":overlay_display,"overlay_blocks_body":true
        })
    );
    let (changed, candidate) = actual_payload.deferred_probe_against(&expected);
    eprintln!("[stream-admission-coverage] raw_lighting_difference_paths={changed}");
    if let Some(path) = candidate {
        admit_deferred_probe(&mut view, &mut engine, &actual_payload, path);
        view.unload(&mut engine);
    } else {
        // Only the synchronous snapshot may still have an unbound probe. Replay its
        // real views with the same fixed clock before admitting that actual mesh.
        let (_, path) = expected.deferred_probe_against(&actual_payload);
        let path = path.expect("a hidden pending MODD must cover the measured lighting differences, or the equal snapshots");
        view.unload(&mut engine);
        let mut sync = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
        settle(&mut sync, &mut engine, at);
        let _ = super::super::tests::render(&mut sync, &mut engine);
        sync.set_client_focus(adjacent).unwrap();
        settle(&mut sync, &mut engine, adjacent);
        let _ = super::super::tests::render(&mut sync, &mut engine);
        let previous = super::super::tests::payload(&sync, &engine);
        assert!(expected == previous, "replayed synchronous world changed the admission witness");
        admit_deferred_probe(&mut sync, &mut engine, &previous, path);
        sync.unload(&mut engine);
    }
}
