//! Opt-in original-data tests. No socket, account, generated source art or MPQ writes.
use super::*;
use myth::resources::texture::TextureSource;
use std::collections::HashMap;

fn data() -> std::path::PathBuf {
    std::env::var_os("MYTH_WOW_DATA")
        .map(std::path::PathBuf::from)
        .or_else(benilla_formats::wow_data)
        .expect("set MYTH_WOW_DATA to installed read-only Data")
}
fn options() -> ViewOptions {
    ViewOptions {
        data: data(),
        ..Default::default()
    }
}
const CLOCK: f64 = 123.25;
fn finish(job: &mut ClientWorldLoad, view: &mut WorldView, engine: &mut Engine) {
    let deadline = Instant::now() + Duration::from_secs(180);
    while !job.tick(engine, view).expect("real source load tick") {
        assert!(
            Instant::now() < deadline,
            "source job did not settle: {:?}",
            job.progress()
        );
        // No extra world/animation tick: both routes attach at the same source
        // clock. Native pump/cover responsiveness has its own actual Client test.
        std::thread::sleep(Duration::from_millis(1));
    }
}
pub(super) fn render(view: &mut WorldView, engine: &mut Engine) -> Vec<u8> {
    let mut pixels = Vec::new();
    for _ in 0..3 {
        view.compose(engine)
            .expect("real final source world composition")
            .0
            .render();
        pixels = engine.renderer.readback_pixels().unwrap();
    }
    pixels
}
fn settle_view(view: &mut WorldView, engine: &mut Engine) {
    // A fixed source eye overlooking the actual human starting tile, independent
    // of how many host frames the worker happened to need.
    let mut eye = view.options.anchor_wow;
    eye[2] += 18.;
    view.set_client_camera(engine, eye, Quat::from_euler(EulerRot::YXZ, 0., -0.35, 0.))
        .unwrap();
    // Fixed clocks do not discharge the WDL publisher's actual resource debt.
    // Use its existing readiness observer, as the same-world boundary case does.
    let local_eye = menilla_assets::wow_to_myth(eye) - view.origin;
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        view.update(engine, 0.).unwrap();
        engine.update(0.);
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
    assert_eq!(view.seconds, CLOCK);
    assert_eq!(view.scene_clock.get(), CLOCK);
}

#[derive(Debug, PartialEq)]
struct GeometryPayload {
    attributes: Vec<(String, String, u64, u32, u64, String, Option<Arc<Vec<u8>>>)>,
    indices: Option<(String, u32, Option<Arc<Vec<u8>>>)>,
}
#[derive(Debug, PartialEq)]
struct ImagePayload {
    shape: [u32; 4],
    format: String,
    dimension: String,
    bytes: Vec<u8>,
}
#[derive(Debug, PartialEq)]
struct TexturePayload {
    image: usize,
    view: String,
    sampler: String,
    color: String,
    mips: bool,
}
#[derive(Debug, PartialEq)]
struct MaterialPayload {
    shader: String,
    settings: String,
    pipeline: String,
    uniforms: Vec<u8>,
    textures: Vec<usize>,
}
#[derive(Debug, PartialEq)]
pub(super) struct Payload {
    nodes: Vec<(String, [u32; 16], bool, usize, usize)>,
    geometries: Vec<GeometryPayload>,
    materials: Vec<MaterialPayload>,
    textures: Vec<TexturePayload>,
    images: Vec<ImagePayload>,
}
impl Payload {
    /// Bounded diagnostics only: acceptance still compares the complete payload.
    pub(super) fn first_difference(&self, other: &Self) -> serde_json::Value {
        fn first<T: PartialEq>(a: &[T], b: &[T]) -> Option<usize> {
            a.iter()
                .zip(b)
                .position(|(a, b)| a != b)
                .or_else(|| (a.len() != b.len()).then_some(a.len().min(b.len())))
        }
        fn texture_equal(a: &Payload, ai: usize, b: &Payload, bi: usize) -> bool {
            let (a_texture, b_texture) = (&a.textures[ai], &b.textures[bi]);
            a_texture.view == b_texture.view
                && a_texture.sampler == b_texture.sampler
                && a_texture.color == b_texture.color
                && a_texture.mips == b_texture.mips
                && a.images[a_texture.image] == b.images[b_texture.image]
        }
        fn material_equal(a: &Payload, ai: usize, b: &Payload, bi: usize) -> bool {
            let (am, bm) = (&a.materials[ai], &b.materials[bi]);
            am.shader == bm.shader
                && am.settings == bm.settings
                && am.pipeline == bm.pipeline
                && am.uniforms == bm.uniforms
                && am.textures.len() == bm.textures.len()
                && am
                    .textures
                    .iter()
                    .zip(&bm.textures)
                    .all(|(&ai, &bi)| texture_equal(a, ai, b, bi))
        }
        let node = first(&self.nodes, &other.nodes);
        let geometry = first(&self.geometries, &other.geometries);
        let material = first(&self.materials, &other.materials);
        let texture = first(&self.textures, &other.textures);
        let image = first(&self.images, &other.images);
        let resolved_node_difference = self.nodes.iter().zip(&other.nodes).position(|(a, b)| {
            a.0 != b.0
                || a.1 != b.1
                || a.2 != b.2
                || self.geometries[a.3] != other.geometries[b.3]
                || !material_equal(self, a.4, other, b.4)
        });
        let material_detail=material.and_then(|i|self.materials.get(i).zip(other.materials.get(i))).map(|(a,b)| {
            let words=a.uniforms.chunks_exact(4).zip(b.uniforms.chunks_exact(4)).enumerate()
                .filter_map(|(i,(a,b))| {
                    let (a,b)=(u32::from_le_bytes(a.try_into().unwrap()),u32::from_le_bytes(b.try_into().unwrap()));
                    (a!=b).then(||serde_json::json!({"offset":i*4,"vec4":i/4,"lane":i%4,
                        "expected_bits":a,"actual_bits":b,
                        "expected_float":f32::from_bits(a).is_finite().then_some(f32::from_bits(a)),
                        "actual_float":f32::from_bits(b).is_finite().then_some(f32::from_bits(b))}))
                }).take(24).collect::<Vec<_>>();
            serde_json::json!({"shader":[a.shader,b.shader],"settings_equal":a.settings==b.settings,
                "pipeline_equal":a.pipeline==b.pipeline,"uniform_lengths":[a.uniforms.len(),b.uniforms.len()],
                "first_uniform_byte":first(&a.uniforms,&b.uniforms),"uniform_words":words,
                "texture_slots":[a.textures,b.textures]})
        });
        let geometry_detail=geometry.and_then(|i|self.geometries.get(i).zip(other.geometries.get(i))).map(|(a,b)| {
            let attribute=first(&a.attributes,&b.attributes);
            let data=attribute.and_then(|i|a.attributes.get(i).zip(b.attributes.get(i))).map(|(a,b)| {
                serde_json::json!({"expected_meta":[a.0,a.1,a.2.to_string(),a.3.to_string(),a.4.to_string(),a.5],
                    "actual_meta":[b.0,b.1,b.2.to_string(),b.3.to_string(),b.4.to_string(),b.5],
                    "byte_lengths":[a.6.as_ref().map(|d|d.len()),b.6.as_ref().map(|d|d.len())],
                    "first_data_byte":a.6.as_ref().zip(b.6.as_ref()).and_then(|(a,b)|first(a,b))})
            });
            serde_json::json!({"attribute_counts":[a.attributes.len(),b.attributes.len()],
                "first_attribute":attribute,"attribute":data,"index_equal":a.indices==b.indices})
        });
        let image_detail=image.and_then(|i|self.images.get(i).zip(other.images.get(i))).map(|(a,b)|serde_json::json!({
            "shape":[a.shape,b.shape],"format":[a.format,b.format],"dimension":[a.dimension,b.dimension],
            "byte_lengths":[a.bytes.len(),b.bytes.len()],"first_byte":first(&a.bytes,&b.bytes)}));
        serde_json::json!({"counts":{"nodes":[self.nodes.len(),other.nodes.len()],
            "geometry":[self.geometries.len(),other.geometries.len()],"materials":[self.materials.len(),other.materials.len()],
            "textures":[self.textures.len(),other.textures.len()],"images":[self.images.len(),other.images.len()]},
            "first_node":node,"expected_node":node.and_then(|i|self.nodes.get(i)),"actual_node":node.and_then(|i|other.nodes.get(i)),
            "resolved_node_payload_equal_ignoring_resource_slot_numbering":self.nodes.len()==other.nodes.len() && resolved_node_difference.is_none(),
            "first_resolved_node_difference":resolved_node_difference,
            "first_geometry":geometry,"geometry":geometry_detail,"first_material":material,"material":material_detail,
            "first_texture":texture,"expected_texture":texture.and_then(|i|self.textures.get(i)).map(|t|format!("{t:?}")),
            "actual_texture":texture.and_then(|i|other.textures.get(i)).map(|t|format!("{t:?}")),
            "first_image":image,"image":image_detail})
    }
}
/// Actual published CPU geometry, uniforms, sampler state and complete image
/// bytes, deduplicated by handle only within this one scene. No backend IDs or
/// hashes stand in for content equality between the two publication routes.
pub(super) fn payload(view: &WorldView, engine: &Engine) -> Payload {
    payload_kind(view, engine, false)
}
/// The same complete resource observer for scene roots outside tile/placement
/// ownership, including liquid, sky, cloud, celestial and WDL draw owners.
pub(super) fn remaining_scene_payload(view: &WorldView, engine: &Engine) -> Payload {
    payload_kind(view, engine, true)
}
fn payload_kind(view: &WorldView, engine: &Engine, remaining: bool) -> Payload {
    let mut out = Payload {
        nodes: Vec::new(),
        geometries: Vec::new(),
        materials: Vec::new(),
        textures: Vec::new(),
        images: Vec::new(),
    };
    let mut geometries = HashMap::new();
    let mut materials = HashMap::new();
    let mut textures = HashMap::new();
    let mut images = HashMap::new();
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let mut roots = Vec::new();
    for (tile, t) in &view.tiles {
        roots.push((format!("terrain/{}/{}", tile.0, tile.1), t.root));
    }
    for (id, p) in &view.placements {
        roots.push((format!("placement/{}/{}", id.0, id.1), p.root));
    }
    if remaining {
        let placed: BTreeSet<_> = roots.iter().map(|(_, node)| *node).collect();
        let source_roots: BTreeMap<_, _> = view
            .atmosphere
            .as_ref()
            .map(|atmosphere| atmosphere.source_draw_roots())
            .unwrap_or_default()
            .into_iter()
            .map(|(path, node)| (node, path))
            .collect();
        let mut extra = scene
            .nodes
            .iter()
            .filter(|(node, value)| value.parent().is_none() && !placed.contains(node))
            .map(|(node, _)| {
                (
                    source_roots
                        .get(&node)
                        .cloned()
                        .unwrap_or_else(|| scene.name(node).unwrap_or("unnamed").to_owned()),
                    node,
                )
            })
            .collect::<Vec<_>>();
        extra.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut ordinals = BTreeMap::<String, usize>::new();
        roots = extra
            .into_iter()
            .map(|(name, node)| {
                if let Some(path) = source_roots.get(&node) {
                    return (format!("remaining/{path}"), node);
                }
                let ordinal = ordinals.entry(name.clone()).or_default();
                let path = format!("remaining/{name}/{}", *ordinal);
                *ordinal += 1;
                (path, node)
            })
            .collect();
    }
    let mut pending = roots;
    while let Some((path, node)) = pending.pop() {
        let n = scene.node(node).unwrap();
        for (index, &child) in n.children().iter().enumerate().rev() {
            pending.push((format!("{path}/{index}"), child));
        }
        let Some(mesh) = scene.mesh(node) else {
            continue;
        };
        let geometry = *geometries.entry(mesh.geometry).or_insert_with(|| {
            let geometry = engine.assets.geometries.get(mesh.geometry).unwrap();
            let mut attributes = geometry
                .attributes()
                .iter()
                .map(|(name, a)| {
                    (
                        name.clone(),
                        format!("{:?}", a.format),
                        a.offset,
                        a.count,
                        a.stride,
                        format!("{:?}", a.step_mode),
                        a.data.clone(),
                    )
                })
                .collect::<Vec<_>>();
            attributes.sort_by(|a, b| a.0.cmp(&b.0));
            let indices = geometry
                .index_attribute()
                .map(|i| (format!("{:?}", i.format), i.count, i.data.clone()));
            let slot = out.geometries.len();
            out.geometries.push(GeometryPayload {
                attributes,
                indices,
            });
            slot
        });
        let material = *materials.entry(mesh.material).or_insert_with(|| {
            let material = engine.assets.materials.get(mesh.material).unwrap();
            let mut uniforms = Vec::new();
            material.with_uniform_bytes(&mut |b| uniforms.extend_from_slice(b));
            let mut sources = Vec::new();
            material.visit_textures(&mut |source| sources.push(*source));
            let refs = sources
                .into_iter()
                .map(|source| {
                    let TextureSource::Asset(handle) = source else {
                        panic!("resident world asset uses an unexpected GPU attachment");
                    };
                    *textures.entry(handle).or_insert_with(|| {
                        let texture = engine.assets.textures.get(handle).unwrap();
                        let image = *images.entry(texture.image).or_insert_with(|| {
                            let image = engine.assets.images.get(texture.image).unwrap();
                            let slot = out.images.len();
                            out.images.push(ImagePayload {
                                shape: [
                                    image.width,
                                    image.height,
                                    image.depth,
                                    image.mip_level_count,
                                ],
                                format: format!("{:?}", image.format()),
                                dimension: format!("{:?}", image.dimension()),
                                bytes: image
                                    .with_data(|b| b.to_vec())
                                    .expect("original resident CPU image bytes"),
                            });
                            slot
                        });
                        let slot = out.textures.len();
                        out.textures.push(TexturePayload {
                            image,
                            view: format!("{:?}", texture.view_dimension),
                            sampler: format!("{:?}", texture.sampler),
                            color: format!("{:?}", texture.color_space),
                            mips: texture.generate_mipmaps,
                        });
                        slot
                    })
                })
                .collect();
            let m = material.as_renderable();
            let slot = out.materials.len();
            out.materials.push(MaterialPayload {
                shader: m.shader_name().into(),
                settings: format!("{:?}", m.settings()),
                pipeline: format!("{:?}", m.pipeline_overrides()),
                uniforms,
                textures: refs,
            });
            slot
        });
        out.nodes.push((
            path,
            Mat4::from(scene.world_transform(node).unwrap())
                .to_cols_array()
                .map(f32::to_bits),
            n.visible,
            geometry,
            material,
        ));
    }
    out
}
fn changed(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count()
}

/// Reconstruct the pre-cell publisher from actual packed source chunks. This
/// deliberately does not call the production cell builder. The old interleaved
/// stream was sorted by attribute name: COLOR, NORMAL, POSITION, UV, UV1.
fn original_chunk_geometry(
    chunk: &benilla_formats::source_terrain::TerrainChunk,
    origin: Vec3,
) -> myth::resources::Geometry {
    use myth::resources::Geometry;
    let mut vertices = Vec::<f32>::with_capacity(chunk.positions.len() * 14);
    for i in 0..chunk.positions.len() {
        vertices.extend(chunk.layers.map(|v| v as f32));
        vertices.extend(chunk.normals[i]);
        vertices.extend((Vec3::from(chunk.positions[i]) - origin).to_array());
        vertices.extend(chunk.uvs[i]);
        vertices.extend([chunk.alpha as f32, chunk.shadow as f32]);
    }
    let mut geometry = Geometry::new();
    geometry.set_interleaved_attributes(
        bytemuck::cast_slice(&vertices).to_vec(),
        56,
        vec![
            ("color", wgpu::VertexFormat::Float32x4, 0),
            ("normal", wgpu::VertexFormat::Float32x3, 16),
            ("position", wgpu::VertexFormat::Float32x3, 28),
            ("uv", wgpu::VertexFormat::Float32x2, 40),
            ("uv1", wgpu::VertexFormat::Float32x2, 48),
        ],
    );
    geometry.set_indices_u32(&chunk.indices);
    geometry.set_static_vertex_streams(true);
    geometry
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; original chunk/cell pixels"]
fn installed_terrain_cells_match_original_chunks_at_fixed_clock() {
    use myth::resources::Mesh;
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(96, 96, None)).unwrap();
    let mut view = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    settle_view(&mut view, &mut engine);

    // Read the same authored ADTs independently. Reuse the actual live tile
    // material, arrays and SourceLightBindings; no second light sample/publication.
    let residents: Vec<_> = view
        .tiles
        .iter()
        .map(|(&key, t)| (key, t.root, t._terrain.material, t.source.clone()))
        .collect();
    assert!(!residents.is_empty());
    let mut originals = Vec::new();
    for (key, root, material, source) in residents {
        let raw = benilla_formats::load_tile_mesh(&mut view.chain, &view.options.map, key.0, key.1)
            .unwrap();
        let tile =
            menilla_assets::terrain_packing::build_tile(&mut view.chain, &source, &raw.chunks)
                .unwrap();
        let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
        originals.push((
            root,
            scene.node(root).unwrap().visible,
            scene.world_transform(root).unwrap(),
            material,
            tile,
        ));
    }

    // Choose an actual authored, upward-facing terrain triangle near the anchor.
    // A source terrain query must agree with it, and the real physical query
    // must reach that terrain without a WMO/doodad hull above it. Keep all model
    // and portal owners live; the test never clears scene geometry to expose ADT.
    let anchor = menilla_assets::wow_to_myth(view.options.anchor_wow);
    let mut candidates = Vec::new();
    let ground = view.rooms.ground_query().unwrap();
    for (_, _, _, _, tile) in &originals {
        for chunk in &tile.chunks {
            for tri in chunk.indices.chunks_exact(3) {
                let [a, b, c] =
                    [tri[0], tri[1], tri[2]].map(|i| Vec3::from(chunk.positions[i as usize]));
                if (b - a).cross(c - a).y <= 0. {
                    continue;
                }
                let point = (a + b + c) / 3.;
                candidates.push(((point - anchor).length_squared(), point));
            }
        }
    }
    candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let (target, terrain_height) = candidates
        .into_iter()
        .find_map(|(_, point)| {
            let wow = menilla_assets::myth_to_wow(point);
            let height = view.rooms.prepared().unwrap().terrain_height_under(wow)?;
            let eye = point + Vec3::Y * 12.;
            let physical = ground.cast_down(eye, 12.25)?;
            ((height - point.y).abs() < 0.01
                && (physical - height).abs() < 0.01
                && ground.entity_outdoors(eye))
            .then_some((point, height))
        })
        .expect("actual loaded ADT must provide unobstructed exterior terrain");
    let eye_wow = menilla_assets::myth_to_wow(target + Vec3::Y * 12.);
    view.set_client_camera(
        &mut engine,
        eye_wow,
        Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
    )
    .unwrap();
    let local_eye = menilla_assets::wow_to_myth(eye_wow) - view.origin;
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        // Sample the actual new camera before freezing any source owner.
        view.update(&mut engine, 0.).unwrap();
        engine.update(0.);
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
            "top-down source horizon must settle"
        );
    }
    view.prepare_render(&mut engine).unwrap();
    let camera_verdict = view.rooms.verdict().unwrap();
    assert!(
        camera_verdict.claim.is_none(),
        "authored top-down camera must remain exterior"
    );
    let camera_facts = serde_json::json!({
        "eye_wow":eye_wow,"target_wow":menilla_assets::myth_to_wow(target),
        "terrain_height":terrain_height,"camera_terrain_height":camera_verdict.terrain_z,
        "camera_claim":format!("{:?}",camera_verdict.claim),
        "source_clock":view.seconds
    });
    eprintln!("[terrain-cell-camera] {camera_facts}");

    // Myth node visibility is per mesh leaf, not inherited from an empty
    // prefab root (render/graph/extracted.rs). Save the actual source writer
    // outputs and hide those leaves in the negative-control/oracle phases.
    let mut cell_leaves = Vec::new();
    {
        let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
        let mut pending: Vec<_> = originals.iter().map(|o| o.0).collect();
        while let Some(node) = pending.pop() {
            let n = scene.node(node).unwrap();
            pending.extend_from_slice(n.children());
            if scene.mesh(node).is_some() {
                cell_leaves.push((node, n.visible));
            }
        }
    }
    assert!(cell_leaves.iter().any(|(_, visible)| *visible));
    let cell_pixels = render(&mut view, &mut engine);
    let cell_control = render(&mut view, &mut engine);
    let remaining = remaining_scene_payload(&view, &engine);
    let cell_nodes = view.rooms.stats()["terrain_nodes"].as_u64().unwrap();
    let horizon = view.atmosphere.as_ref().unwrap().audit()["wdl_tiles"].clone();
    {
        let scene = engine
            .scene_manager
            .get_scene_mut(view.scene_handle)
            .unwrap();
        for (root, _, _, _, _) in &originals {
            scene.edit_node(*root).set_visible(false);
        }
        for (leaf, _) in &cell_leaves {
            scene.edit_node(*leaf).set_visible(false);
        }
        scene.prepare_render();
    }
    let no_terrain = render(&mut view, &mut engine);

    let mut temporary_roots = Vec::new();
    let mut temporary_geometries = Vec::new();
    {
        let scene = engine
            .scene_manager
            .get_scene_mut(view.scene_handle)
            .unwrap();
        for (_, _, world, material, tile) in &originals {
            let root = scene.add_node(Node::new());
            scene.set_node_local_affine_override(root, Some(*world));
            for chunk in tile.chunks.iter().filter(|c| c.indices.len() >= 3) {
                let geometry = engine
                    .assets
                    .geometries
                    .add(original_chunk_geometry(chunk, view.origin));
                temporary_geometries.push(geometry);
                scene.add_mesh_to_parent(Mesh::new(geometry, *material), root);
            }
            // Exercise the actual live WorldRooms terrain AABB/exterior writer.
            view.rooms.bind_terrain(scene, &engine.assets, root);
            temporary_roots.push(root);
        }
        scene.prepare_render();
        view.rooms.publish_terrain(scene, view.origin);
        // The real source publisher also visits existing cell bindings. Keep
        // their entire mesh population excluded from the independent oracle.
        for (leaf, _) in &cell_leaves {
            scene.edit_node(*leaf).set_visible(false);
        }
    }
    // From the first cell capture through restoration there is no WorldView or
    // engine update: actor/animation, atmosphere, lights and source clocks stay put.
    let chunk_pixels = render(&mut view, &mut engine);
    let chunk_control = render(&mut view, &mut engine);
    let chunk_nodes = temporary_geometries.len();
    {
        let scene = engine
            .scene_manager
            .get_scene_mut(view.scene_handle)
            .unwrap();
        for root in &temporary_roots {
            scene.remove_node(*root);
        }
        for (root, visible, _, _, _) in &originals {
            scene.edit_node(*root).set_visible(*visible);
        }
        scene.prepare_render();
        // This also prunes the removed temporary terrain bindings.
        view.rooms.publish_terrain(scene, view.origin);
        for (leaf, visible) in &cell_leaves {
            scene.edit_node(*leaf).set_visible(*visible);
        }
    }
    for geometry in &temporary_geometries {
        assert!(engine.assets.geometries.remove(*geometry).is_some());
    }
    let restored = render(&mut view, &mut engine);
    let restored_control = render(&mut view, &mut engine);
    let restored_remaining = remaining_scene_payload(&view, &engine);
    let restored_nodes = view.rooms.stats()["terrain_nodes"].as_u64().unwrap();

    let lengths_equal = [
        &cell_control,
        &no_terrain,
        &chunk_pixels,
        &chunk_control,
        &restored,
        &restored_control,
    ]
    .iter()
    .all(|p| p.len() == cell_pixels.len());
    let evidence = serde_json::json!({
        "source_clock":CLOCK,"camera":camera_facts,"tiles":originals.len(),"cell_nodes":cell_nodes,
        "original_chunk_nodes":chunk_nodes,"restored_cell_nodes":restored_nodes,
        "cell_control_changed":changed(&cell_pixels,&cell_control),
        "chunk_control_changed":changed(&chunk_pixels,&chunk_control),
        "restored_control_changed":changed(&restored,&restored_control),
        "cell_chunk_changed":changed(&cell_pixels,&chunk_pixels),
        "restoration_changed":changed(&cell_pixels,&restored),
        "terrain_hidden_changed":changed(&cell_pixels,&no_terrain),
        "remaining_scene_restored":remaining==restored_remaining,
        "wdl_tiles":horizon,"temporary_geometries_released":temporary_geometries.len()
    });
    eprintln!("[terrain-cell-original-chunk-parity] {evidence}");
    assert!(lengths_equal && cell_pixels.len() == 96 * 96 * 4);
    assert!(cell_pixels == cell_control, "cell render/render control");
    assert!(chunk_pixels == chunk_control, "chunk render/render control");
    assert!(
        restored == restored_control,
        "restored render/render control"
    );
    assert!(
        changed(&cell_pixels, &no_terrain) > 0,
        "terrain must contribute actual GPU pixels"
    );
    assert!(
        cell_pixels == chunk_pixels,
        "fixed-clock original chunk/cell pixels differ: {evidence}"
    );
    assert!(
        cell_pixels == restored,
        "restoring actual cell owner changed pixels: {evidence}"
    );
    assert!(
        remaining == restored_remaining,
        "non-terrain resource payload changed"
    );
    assert_eq!(cell_nodes, restored_nodes);
    assert_eq!(view.seconds, CLOCK);
    assert_eq!(view.scene_clock.get(), CLOCK);
    assert_eq!(
        view.atmosphere.as_ref().unwrap().audit()["wdl_tiles"],
        horizon
    );
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    for root in temporary_roots {
        assert!(scene.node(root).is_none());
    }
    for (root, visible, _, _, _) in originals {
        assert_eq!(scene.node(root).unwrap().visible, visible);
    }
    for (leaf, visible) in cell_leaves {
        assert_eq!(scene.node(leaf).unwrap().visible, visible);
    }
    view.unload(&mut engine);
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; actual source assets"]
fn installed_async_world_matches_sync_publication_and_canceled_job_cannot_revive_its_scene() {
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let mut synchronous = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    let sync_publication_profile = synchronous.placement_profile();
    settle_view(&mut synchronous, &mut engine);
    let sync_payload = payload(&synchronous, &engine);
    assert!(!sync_payload.nodes.is_empty() && !sync_payload.images.is_empty());
    let sync_pixels = render(&mut synchronous, &mut engine);
    let sync_control = render(&mut synchronous, &mut engine);
    assert_eq!(
        changed(&sync_pixels, &sync_control),
        0,
        "sync render/render control must be exact"
    );
    assert!(
        sync_pixels
            .chunks_exact(4)
            .filter(|p| *p != &sync_pixels[..4])
            .count()
            > 24,
        "actual source frame must be nonempty"
    );
    synchronous.unload(&mut engine);

    // Wait for an actual resource-bearing message, then cancel while the
    // bounded worker may be preparing/sending its next model. No scene or file
    // mutation can be performed by that detached CPU owner.
    let (canceled, old_job) =
        WorldView::begin_client_load_at(&mut engine, options(), CLOCK).unwrap();
    let old_scene = canceled.scene_handle;
    let cancellation = old_job.cancel.clone();
    loop {
        let message = old_job
            .receiver
            .recv_timeout(Duration::from_secs(180))
            .expect("real canceled job resource")
            .unwrap();
        if matches!(message, Prepared::Terrain { .. } | Prepared::Model { .. }) {
            drop(message);
            break;
        }
    }
    let drop_started = Instant::now();
    drop(old_job);
    let drop_ms = drop_started.elapsed().as_secs_f64() * 1000.;
    assert!(
        drop_ms < 1000.,
        "cancel must not join source decoding: {drop_ms}ms"
    );
    assert!(cancellation.load(Ordering::Relaxed));
    canceled.unload(&mut engine);
    assert!(engine.scene_manager.get_scene(old_scene).is_none());

    let (mut asynchronous, mut job) =
        WorldView::begin_client_load_at(&mut engine, options(), CLOCK).unwrap();
    let active = asynchronous.scene_handle;
    finish(&mut job, &mut asynchronous, &mut engine);
    eprintln!(
        "WORLD_PLACEMENT_PROFILE {}",
        serde_json::json!({
            "synchronous":sync_publication_profile,"asynchronous":asynchronous.placement_profile()
        })
    );
    let progress = job.progress();
    drop(job);
    let wait = Instant::now();
    while Arc::strong_count(&cancellation) > 1 {
        assert!(
            wait.elapsed() < Duration::from_secs(30),
            "canceled source worker did not leave its bounded send/decode"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(engine.scene_manager.active_handle(), Some(active));
    assert!(engine.scene_manager.get_scene(old_scene).is_none());
    asynchronous.client_collision_geometry(&engine).unwrap();
    settle_view(&mut asynchronous, &mut engine);
    let async_payload = payload(&asynchronous, &engine);
    // Compare content before the GPU experiment, with a compact diagnostic;
    // never print image bytes or the full original-data payload on failure.
    let changed_nodes = sync_payload
        .nodes
        .iter()
        .zip(&async_payload.nodes)
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        sync_payload.nodes.len() == async_payload.nodes.len() && changed_nodes == 0,
        "actual node payload differs: sync={} async={} changed={changed_nodes}",
        sync_payload.nodes.len(),
        async_payload.nodes.len()
    );
    assert!(
        sync_payload.geometries == async_payload.geometries,
        "actual geometry attribute/index bytes differ"
    );
    assert!(
        sync_payload.materials == async_payload.materials,
        "actual material settings/uniform bytes differ"
    );
    assert!(
        sync_payload.textures == async_payload.textures,
        "actual texture view/sampler/color/mip state differs"
    );
    assert!(
        sync_payload.images == async_payload.images,
        "actual complete source image bytes differ"
    );
    let async_pixels = render(&mut asynchronous, &mut engine);
    let async_control = render(&mut asynchronous, &mut engine);
    assert_eq!(
        changed(&async_pixels, &async_control),
        0,
        "async render/render control must be exact"
    );
    eprintln!(
        "[world-loading-parity] {}",
        serde_json::json!({"source_clock":CLOCK,"sync_control_changed":changed(&sync_pixels,&sync_control),"async_control_changed":changed(&async_pixels,&async_control),"route_changed":changed(&sync_pixels,&async_pixels),"meshes":sync_payload.nodes.len(),"geometries":sync_payload.geometries.len(),"materials":sync_payload.materials.len(),"images":sync_payload.images.len(),"cancel_drop_ms":drop_ms,"load":progress})
    );
    assert_eq!(
        changed(&sync_pixels, &async_pixels),
        0,
        "fixed-clock source sync/async output must be byte exact"
    );
    assert_eq!(asynchronous.seconds, CLOCK);
    assert!(asynchronous.client_load_facts().presentable);
    asynchronous.unload(&mut engine);
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; actual failed Chain read"]
fn installed_failed_optional_model_settles_and_actor_item_debt_does_not_hold_world_cover() {
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(32, 32, None)).unwrap();
    let (mut view, mut job) =
        WorldView::begin_client_load_at(&mut engine, options(), CLOCK).unwrap();
    // A channels-only forwarder inserts one actual failed Chain read before
    // the worker's original Finish. The host still drives the normal tick:
    // placement begin / each MODD / finish and the 4ms budget are not bypassed.
    let path = r"World\Generic\PassiveDoodads\MenillaMissingOptionalFixture\Absent.mdx";
    let identity = (false, u32::MAX - 7);
    let (sender, receiver) = mpsc::sync_channel(2);
    let original = std::mem::replace(&mut job.receiver, receiver);
    let assets = engine.assets.clone();
    let lights = view.lights.bindings();
    let origin = view.origin;
    let at = view.options.anchor_wow;
    let tile = benilla_formats::world_to_tile(at[0], at[1]);
    let data = view.options.data.clone();
    let cancel = job.cancel.clone();
    let forwarder = std::thread::spawn(move || -> Result<()> {
        for message in original {
            match message? {
                Prepared::Plan(total) => sender.send(Ok(Prepared::Plan(total + 1)))?,
                Prepared::Finish(cache) => {
                    let mut chain = Chain::open(&data)?;
                    // prepare_model's real missing-MPQ path sends FailedModel;
                    // no synthetic success/failure flag stands in for the read.
                    prepare_model(
                        &sender,
                        &cancel,
                        &mut chain,
                        &assets,
                        &lights,
                        origin,
                        path,
                        &mut BTreeSet::new(),
                        &mut BTreeMap::new(),
                    )?;
                    sender.send(Ok(Prepared::Placement {
                        tile: Some(tile),
                        placement: Placement {
                            wmo: false,
                            id: identity.1,
                            path: path.into(),
                            at,
                            rotation: [0.; 3],
                            scale: 1.,
                            doodad_set: 0,
                            name_set: 0,
                        },
                    }))?;
                    sender.send(Ok(Prepared::Finish(cache)))?;
                    return Ok(());
                }
                message => sender.send(Ok(message))?,
            }
        }
        anyhow::bail!("source FIFO ended without its original Finish")
    });
    finish(&mut job, &mut view, &mut engine);
    assert_eq!(job.progress.ready, job.progress.total);
    forwarder.join().expect("source fault forwarder").unwrap();
    drop(job);
    let mut chain = Chain::open(&view.options.data).unwrap();
    view.client_collision_geometry(&engine).unwrap();
    assert!(view.failed_placements.contains(&identity));
    assert!(
        view.model_failures
            .get(&path.to_ascii_lowercase())
            .is_some_and(|error| error.contains("Absent")),
        "the actual missing Chain/M2 path must remain in the settled diagnostic"
    );
    assert!(
        !view.stats.load_errors.is_empty(),
        "the missing optional source retains its diagnostic"
    );
    let facts = view.client_load_facts();
    assert!(facts.presentable && facts.focus_resident);
    assert!(
        view.client_presentable(),
        "settled failure is not an outstanding world cover dependency"
    );
    let display = benilla_formats::CharCreateCatalog::load(&mut chain)
        .unwrap()
        .body_display(1, 0)
        .unwrap();
    let fields = benilla_protocol::ObjectFields::from_pairs(&[
        (2, 0x19),
        (4, 1f32.to_bits()),
        (36, 0x0101),
        (131, display),
        (132, display),
        (260, u32::MAX - 17),
    ])
    .into_created(benilla_protocol::messages::ObjectType::Player);
    let status = view
        .observe_client_actor(
            &mut engine,
            crate::presentation::actors::ActorInput {
                guid: 0x42,
                kind: benilla_protocol::EntityKind::Player,
                fields: &fields,
                position_wow: view.options.anchor_wow,
                orientation: 0.,
            },
            crate::presentation::actors::ActorChange::Create,
        )
        .unwrap();
    assert!(
        matches!(status,crate::presentation::actors::ActorStatus::PendingItems(ref items) if items.contains(&(u32::MAX-17))),
        "actual unresolved equipped item must remain real actor debt"
    );
    assert!(
        view.client_presentable() && view.client_load_facts().presentable,
        "an unrelated actor's real item query is not source terrain/cover readiness"
    );
    eprintln!(
        "[world-loading-failure-settled] {}",
        serde_json::json!({"failed_placements":view.failed_placements.len(),"diagnostics":view.stats.load_errors.len(),"world_presentable":view.client_presentable(),"actor_pending":true,"clock":view.seconds})
    );
    view.unload(&mut engine);
}
