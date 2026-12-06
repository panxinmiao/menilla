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
    source_lighting: Option<SourceLightingPayload>,
}
/// Diagnostic capture of the exact buffer/selection used by the surface shader.
/// The original raw uniform equality remains part of MaterialPayload equality.
#[derive(Debug, PartialEq, serde::Serialize)]
struct SourceLightingPayload {
    flags: [u32; 4],
    sun: [u32; 4],
    tag: u32,
    enabled: bool,
    bound_to_world: bool,
    required_probe: Option<u32>,
    probe_words: Option<Vec<u32>>,
}
#[derive(Debug, PartialEq)]
pub(super) struct Payload {
    nodes: Vec<(String, [u32; 16], bool, usize, usize)>,
    geometries: Vec<GeometryPayload>,
    materials: Vec<MaterialPayload>,
    textures: Vec<TexturePayload>,
    images: Vec<ImagePayload>,
    pending_lighting: Vec<Option<serde_json::Value>>,
    pending_animation: Vec<Option<serde_json::Value>>,
    mesh_visible: Vec<bool>,
    material_visible_anywhere: Vec<bool>,
}
impl Payload {
    /// Pair the same source meshes, after the shader comparison checked their canonical paths.
    /// An equal raw snapshot still needs a real hidden-to-visible admission.
    pub(super) fn deferred_probe_against(&self, other: &Self) -> (usize, Option<&str>) {
        let mut changed = 0;
        let mut first = None;
        let mut changed_candidate = None;
        for (index, (node, peer)) in self.nodes.iter().zip(&other.nodes).enumerate() {
            let light = &self.materials[node.4].source_lighting;
            let differs = *light != other.materials[peer.4].source_lighting;
            changed += usize::from(differs);
            if !node.2
                && light.as_ref().is_some_and(|m| m.required_probe.is_none())
                && self.pending_lighting[index].as_ref().is_some_and(|pending| {
                    pending["interior"] == true && pending["slot"].is_u64()
                })
            {
                first.get_or_insert(node.0.as_str());
                if differs {
                    changed_candidate.get_or_insert(node.0.as_str());
                }
            }
        }
        (changed, if changed == 0 { first } else { changed_candidate })
    }
    pub(super) fn assert_first_probe_admission(&self, previous: &Self, path: &str) {
        let index = self.nodes.iter().position(|n| n.0 == path).unwrap();
        let old_index = previous.nodes.iter().position(|n| n.0 == path).unwrap();
        let node = &self.nodes[index];
        let old = previous.materials[previous.nodes[old_index].4]
            .source_lighting
            .as_ref()
            .unwrap();
        let current = self.materials[node.4].source_lighting.as_ref().unwrap();
        let pending = self.pending_lighting[index].as_ref().unwrap();
        assert!(
            old.required_probe.is_none(),
            "the observed fixture candidate starts with deferred exterior uniforms"
        );
        assert!(
            node.2 && self.mesh_visible[index] && pending["visible"] == true,
            "the actual deferred candidate must be newly visible before its first draw: {path}"
        );
        assert_eq!(
            current.required_probe.map(u64::from),
            pending["slot"].as_u64()
        );
        assert!(current.required_probe.is_some() && current.bound_to_world);
        assert_eq!(
            serde_json::json!(current.probe_words),
            pending["probe_words"]
        );
        assert_eq!(
            f32::from_bits(current.flags[2]) > 0.5,
            pending["interior"].as_bool().unwrap()
        );
        assert_eq!(
            current.sun[0],
            (pending["shade"].as_f64().unwrap() as f32).to_bits()
        );
        assert_eq!(
            current.tag & 0x4000_0000 != 0,
            pending["fog"].as_bool().unwrap()
        );
        {
            let animation = self.pending_animation[index]
                .as_ref()
                .expect("first admission must observe its real instance material-clock producer");
            for (key, ranges) in [
                ("uv0", vec![48..56]),
                ("uv0_affine", vec![64..80]),
                ("uv1", vec![80..88]),
                ("uv1_affine", vec![96..112]),
                ("tint", vec![16..28]),
            ] {
                let words = ranges
                    .into_iter()
                    .flat_map(|range| {
                        self.materials[node.4].uniforms[range]
                            .chunks_exact(4)
                            .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    words,
                    animation[key]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| (v.as_f64().unwrap() as f32).to_bits())
                        .collect::<Vec<_>>(),
                    "the admitted material clock must publish {key} before the first draw"
                );
            }
        }
    }
    fn canonical_pending(value: &Option<serde_json::Value>) -> Option<serde_json::Value> {
        value.clone().map(|mut value| {
            let object = value.as_object_mut().unwrap();
            object.remove("slot"); // An address, resolved into these exact bound-buffer rows.
            if object.get("probe_words").is_some_and(|v| !v.is_null())
                || object.get("is_wmo") == Some(&serde_json::Value::Bool(true))
            {
                object.remove("shade_byte"); // Not consumed by Bake or the WMO light program.
            }
            value
        })
    }
    /// Compare consumers of a frame while retaining the complete raw snapshots
    /// for diagnostics. Hidden publication history is not a rendered value.
    pub(super) fn assert_effective_shader_eq(&self, other: &Self) -> serde_json::Value {
        assert!(
            self.nodes == other.nodes && self.mesh_visible == other.mesh_visible,
            "source node transforms, references or visibility differ"
        );
        assert!(
            self.geometries == other.geometries
                && self.textures == other.textures
                && self.images == other.images,
            "complete source geometry/texture/image payload differs"
        );
        assert_eq!(self.materials.len(), other.materials.len());
        assert_eq!(
            self.material_visible_anywhere, other.material_visible_anywhere,
            "a shared material has different visibility outside the observed roots"
        );
        assert_eq!(
            self.pending_animation, other.pending_animation,
            "registered material channels, canonical clocks or next-drawn samples differ"
        );
        assert_eq!(self.pending_lighting.len(), other.pending_lighting.len());
        for (index, (a, b)) in self
            .pending_lighting
            .iter()
            .zip(&other.pending_lighting)
            .enumerate()
        {
            assert_eq!(
                Self::canonical_pending(a),
                Self::canonical_pending(b),
                "pending light law, fog, shadow or actual seven-row probe differs at {}",
                self.nodes[index].0
            );
        }
        let (mut raw_changes, mut deferred, mut wmo_unused, mut visible_exact) =
            (0usize, 0usize, 0usize, 0usize);
        for (index, (a, b)) in self.materials.iter().zip(&other.materials).enumerate() {
            let all_hidden = !self.material_visible_anywhere[index];
            visible_exact += usize::from(!all_hidden);
            if a == b {
                continue;
            }
            raw_changes += 1;
            if !(a.shader == b.shader
                && a.settings == b.settings
                && a.pipeline == b.pipeline
                && a.textures == b.textures
                && a.uniforms.len() == b.uniforms.len())
            {
                let refs = |payload: &Self| {
                    payload.nodes.iter().enumerate()
                    .filter(|(_,node)|node.4 == index).map(|(i,node)|serde_json::json!({
                        "path":node.0,"node_visible":node.2,"mesh_visible":payload.mesh_visible[i],
                        "pending_light":payload.pending_lighting[i],"producer":payload.pending_animation[i]}))
                    .collect::<Vec<_>>()
                };
                let alpha =
                    |uniforms: &[u8]| f32::from_le_bytes(uniforms[124..128].try_into().unwrap());
                eprintln!(
                    "[stream-material-consumer-difference] {}",
                    serde_json::json!({
                    "material":index,"all_references_hidden":all_hidden,
                    "shader":[a.shader,b.shader],"settings":[a.settings,b.settings],
                    "pipeline":[a.pipeline,b.pipeline],"textures":[a.textures,b.textures],
                    "current_alpha":[alpha(&a.uniforms),alpha(&b.uniforms)],
                    "expected_references":refs(self),"actual_references":refs(other)})
                );
            }
            assert!(
                a.shader == b.shader
                    && a.settings == b.settings
                    && a.pipeline == b.pipeline
                    && a.textures == b.textures
                    && a.uniforms.len() == b.uniforms.len(),
                "material shader/pipeline/sampler references differ at {index}"
            );
            let (sa, sb) = (
                a.source_lighting
                    .as_ref()
                    .expect("changed non-source material"),
                b.source_lighting
                    .as_ref()
                    .expect("changed non-source material"),
            );
            assert!(
                sa.enabled == sb.enabled && sa.bound_to_world && sb.bound_to_world,
                "source availability or actual world buffer owner differs at {index}"
            );
            let is_wmo = f32::from_bits(sa.flags[0]) > 0.5;
            assert_eq!(is_wmo, f32::from_bits(sb.flags[0]) > 0.5);
            let unused_wmo = is_wmo && sa.required_probe.is_none() && sb.required_probe.is_none();
            let hidden_light = all_hidden && !is_wmo;
            if hidden_light {
                // Every mesh sharing this material is hidden in both snapshots
                // (nodes and mesh visibility above are exact). All references
                // must carry a matching pending law and a held probe owner.
                for (i, _) in self.nodes.iter().enumerate().filter(|(_, n)| n.4 == index) {
                    assert!(
                        self.pending_lighting[i].is_some() && other.pending_lighting[i].is_some(),
                        "hidden source material has no canonical pending publisher at {index}"
                    );
                }
                deferred += 1;
            } else {
                assert!(
                    sa.flags == sb.flags
                        && sa.sun == sb.sun
                        && sa.required_probe == sb.required_probe
                        && sa.probe_words == sb.probe_words,
                    "visible source classification or actual selected probe differs at {index}"
                );
            }
            // The WMO shader returns before consuming shade/probe bits6..18.
            // A hidden M2 defers only the publisher's interior/sun/tag lighting
            // fields; its canonical gate/fog/shadow/probe were compared above.
            let tag_bits = if unused_wmo {
                0x0007_ffc0
            } else if hidden_light {
                0x4007_ffc0
            } else {
                0
            };
            assert_eq!(
                (sa.tag ^ sb.tag) & !tag_bits,
                0,
                "consumed source tag bits differ at {index}"
            );
            for (offset, (a, b)) in a.uniforms.iter().zip(&b.uniforms).enumerate() {
                if (256..260).contains(&offset) {
                    continue;
                } // Exact preserved tag bits checked above.
                if hidden_light && ((168..172).contains(&offset) || (176..180).contains(&offset)) {
                    continue;
                }
                // Complete source visibility-deferred material channel groups;
                // alpha/instance/highlight, tint.w and stage1 UV-set stay strict.
                let channel = match offset {
                    48..=55 | 64..=79 => Some(0),
                    80..=87 | 96..=111 => Some(1),
                    16..=27 => Some(2),
                    _ => None,
                };
                if all_hidden
                    && channel.is_some_and(|channel| {
                        self.nodes
                            .iter()
                            .enumerate()
                            .filter(|(_, n)| n.4 == index)
                            .all(|(i, _)| {
                                self.pending_animation[i].as_ref().is_some_and(|v| {
                                    v["enabled"] == true && v["deferred"][channel] == true
                                })
                            })
                    })
                {
                    continue;
                }
                assert_eq!(
                    a, b,
                    "published non-deferred uniform differs at material{index} offset{offset}"
                );
            }
            wmo_unused += usize::from(unused_wmo);
        }
        serde_json::json!({"raw_material_differences":raw_changes,"hidden_deferred_lighting":deferred,
            "wmo_unused_tag_differences":wmo_unused,"visible_materials_strict":visible_exact,
            "pending_semantics_equal":true,"all_bound_probe_rows_and_owners_checked":true})
    }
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
                && am.source_lighting == bm.source_lighting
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
                "texture_slots":[a.textures,b.textures],
                "source_lighting":[a.source_lighting,b.source_lighting]})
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
            "expected_resolved_node":resolved_node_difference.and_then(|i|self.nodes.get(i)),
            "actual_resolved_node":resolved_node_difference.and_then(|i|other.nodes.get(i)),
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
        pending_lighting: Vec::new(),
        pending_animation: Vec::new(),
        mesh_visible: Vec::new(),
        material_visible_anywhere: Vec::new(),
    };
    let mut geometries = HashMap::new();
    let mut materials = HashMap::new();
    let mut textures = HashMap::new();
    let mut images = HashMap::new();
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let mut material_visible = HashMap::new();
    for (node, value) in scene.nodes.iter() {
        if let Some(mesh) = scene.mesh(node) {
            *material_visible.entry(mesh.material).or_insert(false) |=
                value.visible && mesh.visible;
        }
    }
    let pending_animation =
        crate::runtime::wow_material_animation::pending_material_animation(scene);
    let pending_gate_snapshot: BTreeMap<String, serde_json::Value> = view
        .rooms
        .publication_snapshot(scene, &engine.assets)
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|binding| {
            binding["parts"].as_array().unwrap().iter().map(|part| {
                (
                    part["node"].as_str().unwrap().to_owned(),
                    serde_json::json!({
                "visible":part["gate"][0],"fog":part["gate"][1],
                "interior":part["interior"],"slot":part["slot"],
                "shade":part["shade"],"shade_byte":part["shade_byte"],
                "alpha":part["alpha"],"body_alpha":part["body_alpha"],"authored":part["authored"]}),
                )
            })
        })
        .collect();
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
            let source_lighting = material
                .as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()
                .map(|surface| {
                    let flags = surface.model_flags();
                    let sun = surface.sun_scale();
                    let tag = surface.source_tag();
                    assert_eq!(
                        u32::from_le_bytes(uniforms[256..260].try_into().unwrap()),
                        tag,
                        "surface uniform offset256 must be the typed source_tag"
                    );
                    assert_eq!(
                        u32::from_le_bytes(uniforms[168..172].try_into().unwrap()),
                        flags.z.to_bits(),
                        "deferred interior field must retain the typed uniform layout"
                    );
                    assert_eq!(
                        u32::from_le_bytes(uniforms[176..180].try_into().unwrap()),
                        sun.x.to_bits(),
                        "deferred shade selector must retain the typed uniform layout"
                    );
                    // Exact model_surface_backend.wgsl probe-read condition.
                    let required_probe = ((flags.z > 0.5 && flags.x <= 0.5) || sun.x >= 1.5)
                        .then_some((tag >> 6) & 0x1fff);
                    let binding = surface.source_lighting_bindings();
                    let bound_to_world = binding
                        .is_some_and(|binding| Arc::ptr_eq(binding, &view.lights.bindings()));
                    assert!(
                        surface.source_enabled() == 0 || bound_to_world,
                        "enabled world surface must retain its own world's actual light buffers"
                    );
                    let probe_words = required_probe.and_then(|slot| {
                        binding.map(|binding| {
                            let snapshot = binding.probes.snapshot();
                            let begin = slot as usize * 7 * 16;
                            snapshot.bytes()[begin..begin + 7 * 16]
                                .chunks_exact(4)
                                .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
                                .collect()
                        })
                    });
                    SourceLightingPayload {
                        flags: flags.to_array().map(f32::to_bits),
                        sun: sun.to_array().map(f32::to_bits),
                        tag,
                        enabled: surface.source_enabled() != 0,
                        bound_to_world,
                        required_probe,
                        probe_words,
                    }
                });
            let slot = out.materials.len();
            out.materials.push(MaterialPayload {
                shader: m.shader_name().into(),
                settings: format!("{:?}", m.settings()),
                pipeline: format!("{:?}", m.pipeline_overrides()),
                uniforms,
                textures: refs,
                source_lighting,
            });
            out.material_visible_anywhere
                .push(*material_visible.get(&mesh.material).unwrap_or(&false));
            slot
        });
        out.pending_lighting
            .push(pending_gate_snapshot.get(&format!("{node:?}")).map(|gate| {
                let mut gate = gate.clone();
                let material = engine.assets.materials.get(mesh.material).unwrap();
                let surface =
                    material.as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>();
                gate["is_wmo"] =
                    serde_json::json!(surface.is_some_and(|s| s.model_flags().x > 0.5));
                gate["probe_words"] = gate["slot"]
                    .as_u64()
                    .map(|slot| {
                        let binding = surface.unwrap().source_lighting_bindings().unwrap();
                        assert!(Arc::ptr_eq(binding, &view.lights.bindings()));
                        let snapshot = binding.probes.snapshot();
                        let begin = slot as usize * 7 * 16;
                        serde_json::json!(
                            snapshot.bytes()[begin..begin + 7 * 16]
                                .chunks_exact(4)
                                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                                .collect::<Vec<_>>()
                        )
                    })
                    .unwrap_or(serde_json::Value::Null);
                gate
            }));
        out.mesh_visible.push(mesh.visible);
        out.pending_animation
            .push(pending_animation.get(&node).cloned());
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

/// The retained lane replaces color commands, not scene/pick/light owners.
#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; actual retained WMO colors"]
fn installed_retained_wmo_matches_ordinary_color_and_preserves_source_owners() {
    use crate::presentation::actors::ClientPicking;
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(96, 96, None)).unwrap();
    let mut view = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    view.static_world.set_enabled(false);
    view.static_world.set_outdoor_enabled(false);
    settle_view(&mut view, &mut engine);
    // Picking still reads the ordinary prepared collision/model owners.
    view.client_collision_geometry(&engine).unwrap();
    let eligible = view.rooms.retained_wmos(
        engine.scene_manager.get_scene(view.scene_handle).unwrap(),
        &engine.assets,
        view.origin,
        &view.lights.bindings(),
    );
    let drawn_parts = eligible
        .iter()
        .flat_map(|r| &r.parts)
        .filter(|p| p.state.drawn)
        .count();
    assert!(
        drawn_parts > 0,
        "the fixed source camera must admit actual eligible WMO parts: camera={:?} rooms={}",
        view.camera_wow(),
        view.rooms.stats()
    );
    let projection = view.client_camera_projection(&engine, (96, 96)).unwrap();
    let rays = [[48., 48.], [24., 72.], [72., 72.]].map(|p| projection.ray(p).unwrap());
    let pick = |view: &WorldView, engine: &Engine| {
        let mut picking = ClientPicking::default();
        rays.iter()
            .map(|&ray| {
                view.client_pick_ray(engine, &mut picking, ray, [], |_| None)
                    .unwrap()
            })
            .collect::<Vec<_>>()
    };
    let scene_handle = view.scene_handle;
    let identities = |engine: &Engine| {
        let scene = engine.scene_manager.get_scene(scene_handle).unwrap();
        scene
            .nodes
            .iter()
            .map(|(node, value)| {
                (
                    node,
                    value.parent(),
                    value.visible,
                    scene
                        .mesh(node)
                        .map(|mesh| (mesh.geometry, mesh.material, mesh.visible)),
                )
            })
            .collect::<Vec<_>>()
    };
    let submitted = |engine: &Engine| {
        assert!(
            engine
                .renderer
                .latest_rdg_diagnostics()
                .is_some_and(|d| d.queue_submitted()),
            "parity requires this frame to reach the GPU rather than reusing a previous readback"
        );
    };
    let ordinary = render(&mut view, &mut engine);
    submitted(&engine);
    let ordinary_control = render(&mut view, &mut engine);
    submitted(&engine);
    assert!(
        ordinary == ordinary_control,
        "ordinary render/render control must be exact"
    );
    let source_payload = payload(&view, &engine);
    let source_identities = identities(&engine);
    let source_pick = pick(&view, &engine);
    assert!(
        source_pick.iter().any(|p| p.world_distance.is_some()),
        "authored world pick probes must hit live source geometry"
    );
    let source_body = view.client_prepared_body_world().unwrap();
    let source_ground = view.client_ground_query().unwrap();
    let source_cache = format!("{:?}", view.client_collision_stats());
    let collision_revisions = (
        view.client_collision_revision(),
        view.client_static_collision_revision(),
    );
    let cache_unchanged = |view: &WorldView| {
        assert!(Arc::ptr_eq(
            &source_body,
            &view.client_prepared_body_world().unwrap()
        ));
        assert!(Arc::ptr_eq(
            &source_ground,
            &view.client_ground_query().unwrap()
        ));
        assert_eq!(format!("{:?}", view.client_collision_stats()), source_cache);
        assert_eq!(
            (
                view.client_collision_revision(),
                view.client_static_collision_revision(),
            ),
            collision_revisions
        );
    };
    let source_rooms = view.rooms.stats();
    let source_environment = view.environment_publication_diagnostics(&engine).unwrap();
    let light = view.lights.bindings();
    let source_frame = light.frame.snapshot();
    let source_probes = light.probes.snapshot();
    let clocks = [view.seconds, view.wall_seconds, view.scene_clock.get()];
    let before = view.static_gx_stats();
    let before_replacements = before["gpu"]["replacement_frames"].as_u64().unwrap();

    view.static_world.set_enabled(true);
    // Explicit loading work must prepare resident owners even when none can
    // claim a color draw. Restore the real visibility before the pixel/PVS/
    // collision comparison below; the prewarm itself never invents a cohort.
    let prewarm_leaves: Vec<_> = {
        let scene = engine.scene_manager.get_scene(scene_handle).unwrap();
        eligible
            .iter()
            .flat_map(|r| &r.parts)
            .map(|part| (part.draw.node, scene.node(part.draw.node).unwrap().visible))
            .collect()
    };
    for &(leaf, _) in &prewarm_leaves {
        engine
            .scene_manager
            .get_scene_mut(scene_handle)
            .unwrap()
            .edit_node(leaf)
            .set_visible(false);
    }
    view.request_resident_gx_prewarm(1);
    let prewarm_deadline = Instant::now() + Duration::from_secs(180);
    loop {
        render(&mut view, &mut engine);
        submitted(&engine);
        let status = view.resident_gx_prewarm_status();
        if status.completed {
            break;
        }
        assert!(
            Instant::now() < prewarm_deadline,
            "resident hidden GX prewarm did not complete: {status:?} {}",
            view.static_gx_stats()
        );
    }
    let warmed = view.static_gx_stats();
    assert_eq!(
        warmed["gpu"]["replacement_frames"].as_u64().unwrap(),
        before_replacements,
        "hidden prewarm must not encode replacement color draws"
    );
    assert!(
        warmed["gpu"]["geometry_uploads"].as_u64().unwrap() > 0,
        "the installed resident WMO fixture must warm actual GPU geometry"
    );
    view.cancel_resident_gx_prewarm();
    for &(leaf, visible) in &prewarm_leaves {
        engine
            .scene_manager
            .get_scene_mut(scene_handle)
            .unwrap()
            .edit_node(leaf)
            .set_visible(visible);
    }
    let deadline = Instant::now() + Duration::from_secs(180);
    let (retained, ready) = loop {
        // Only render composition advances the source admission quiet counter.
        // No world/engine simulation, source clocks or extra animation samples.
        let pixels = render(&mut view, &mut engine);
        submitted(&engine);
        let stats = view.static_gx_stats();
        assert!(
            stats["last_error"].is_null(),
            "retained source preparation failed: {stats}"
        );
        if stats["gpu"]["replacement_frames"].as_u64().unwrap() > before_replacements
            && stats["gpu"]["last_replaced_items"].as_u64().unwrap() > 0
        {
            break (pixels, stats);
        }
        assert!(
            Instant::now() < deadline,
            "retained WMO never encoded a real replacement: {stats}"
        );
    };
    for counter in ["geometry_uploads", "texture_layer_copies", "pipeline_count"] {
        assert_eq!(
            ready["gpu"][counter], warmed["gpu"][counter],
            "first real visible GX frame must reuse its hidden prewarm: {counter}"
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut extractor = myth::renderer::OwnedViewExtractor::default();
        extractor.enable_scene_stream();
        let packet = view.capture_owned_composition(&mut engine, &mut extractor).unwrap();
        assert_eq!(packet.scene_frame_id().scene_id(), engine.scene_manager.get_scene(scene_handle).unwrap().id());
        assert_eq!(view.static_gx_stats()["claimed_parts"], ready["claimed_parts"]);
        if let Some(times) = packet.source_timings() {
            eprintln!("[owned-wmo-capture] {times:?}");
        }
        let mut receiver = myth::renderer::ViewInstance::default();
        let mut cache = crate::WorldRenderCache::default();
        let previous = engine.renderer.latest_rdg_diagnostics().unwrap().attempt_id();
        packet
            .compose_for(&mut engine.renderer, &mut cache, [None, None], |renderer, packet| {
                renderer.begin_snapshot_view(&mut receiver, packet)
            })
            .unwrap()
            .0
            .render();
        submitted(&engine);
        assert_ne!(engine.renderer.latest_rdg_diagnostics().unwrap().attempt_id(), previous);
        let pixels = engine.renderer.readback_pixels().unwrap();
        assert_eq!(pixels.len(), retained.len());
        let differences = pixels.chunks_exact(4).zip(retained.chunks_exact(4))
            .filter(|(pixel, expected)| pixel != expected).count();
        assert_eq!(differences, 0, "owned and synchronous WMO readbacks differ");
        assert_eq!(
            view.static_gx_pass.stats(), ready["gpu"],
            "publishing a worker frame must preserve the synchronous renderer's installed frame and GPU cache"
        );
    }
    let retained_control = render(&mut view, &mut engine);
    submitted(&engine);
    // A color match must include actual WMO contribution, not an empty/fallback
    // scene. Hide only the admitted, drawn WMO mesh leaves; prefab roots alone
    // do not own visibility in the ordinary renderer. Keep their owners alive.
    let wmo_leaves: Vec<_> = {
        let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
        eligible
            .iter()
            .flat_map(|region| &region.parts)
            .filter(|part| part.state.drawn)
            .map(|part| {
                let node = part.draw.node;
                assert!(scene.mesh(node).is_some());
                (node, scene.node(node).unwrap().visible)
            })
            .collect()
    };
    let set_wmo_visibility = |engine: &mut Engine, restore: bool| {
        let scene = engine.scene_manager.get_scene_mut(scene_handle).unwrap();
        for &(leaf, visible) in &wmo_leaves {
            scene.edit_node(leaf).set_visible(restore && visible);
        }
    };
    // Hidden inputs must suppress a warm cache, then become claimable again
    // without new source/animation samples or changing original owners.
    let active_before = view.static_gx_stats()["gpu"]["replacement_frames"]
        .as_u64()
        .unwrap();
    set_wmo_visibility(&mut engine, false);
    let active_hidden = render(&mut view, &mut engine);
    submitted(&engine);
    let active_hidden_control = render(&mut view, &mut engine);
    submitted(&engine);
    let active_hidden_stats = view.static_gx_stats();
    assert_eq!(active_hidden_stats["claimed_parts"].as_u64().unwrap(), 0);
    assert_eq!(
        active_hidden_stats["gpu"]["replacement_frames"]
            .as_u64()
            .unwrap(),
        active_before
    );
    set_wmo_visibility(&mut engine, true);
    let active_restored = render(&mut view, &mut engine);
    submitted(&engine);
    let active_restored_control = render(&mut view, &mut engine);
    submitted(&engine);
    let active_restored_stats = view.static_gx_stats();
    assert!(
        active_restored_stats["gpu"]["replacement_frames"]
            .as_u64()
            .unwrap()
            > active_before,
        "restored live WMO leaves must resume actual retained encoding: {active_restored_stats}"
    );
    let retained_payload = payload(&view, &engine);
    assert!(
        source_payload == retained_payload,
        "retained changed ordinary source payload: {}",
        source_payload.first_difference(&retained_payload)
    );
    assert!(
        source_identities == identities(&engine),
        "retained changed original node/mesh/material identity or visibility"
    );
    assert!(
        source_pick == pick(&view, &engine),
        "retained changed ordinary source picking/occlusion"
    );
    cache_unchanged(&view);
    assert_eq!(source_rooms, view.rooms.stats());
    assert_eq!(
        source_environment,
        view.environment_publication_diagnostics(&engine).unwrap()
    );
    assert!(
        source_frame.same_snapshot(&light.frame.snapshot()),
        "retained resampled or replaced source light rows"
    );
    assert!(
        source_probes.same_snapshot(&light.probes.snapshot()),
        "retained changed source probe seats/rows"
    );

    let replacements = view.static_gx_stats()["gpu"]["replacement_frames"]
        .as_u64()
        .unwrap();
    view.static_world.set_enabled(false);
    let restored = render(&mut view, &mut engine);
    submitted(&engine);
    let restored_control = render(&mut view, &mut engine);
    submitted(&engine);

    // Keep the ordinary-path hide control independent of the active cache.
    set_wmo_visibility(&mut engine, false);
    let wmo_hidden = render(&mut view, &mut engine);
    submitted(&engine);
    let wmo_hidden_control = render(&mut view, &mut engine);
    submitted(&engine);
    set_wmo_visibility(&mut engine, true);
    let wmo_restored = render(&mut view, &mut engine);
    submitted(&engine);
    let wmo_restored_control = render(&mut view, &mut engine);
    submitted(&engine);
    assert_eq!(
        view.static_gx_stats()["gpu"]["replacement_frames"]
            .as_u64()
            .unwrap(),
        replacements,
        "disabled lane must leave every color draw on the ordinary path"
    );
    let restored_payload = payload(&view, &engine);
    assert!(
        source_payload == restored_payload,
        "restoration changed ordinary source payload: {}",
        source_payload.first_difference(&restored_payload)
    );
    assert!(
        source_identities == identities(&engine),
        "restoration changed original owners"
    );
    assert!(
        source_pick == pick(&view, &engine),
        "restoration changed source picking"
    );
    cache_unchanged(&view);
    assert_eq!(source_rooms, view.rooms.stats());
    assert_eq!(
        source_environment,
        view.environment_publication_diagnostics(&engine).unwrap()
    );
    assert!(source_frame.same_snapshot(&light.frame.snapshot()));
    assert!(source_probes.same_snapshot(&light.probes.snapshot()));
    assert_eq!(
        [view.seconds, view.wall_seconds, view.scene_clock.get()],
        clocks
    );
    assert_eq!(view.seconds, CLOCK);
    assert_eq!(view.scene_clock.get(), CLOCK);
    let evidence = serde_json::json!({"source_clock":CLOCK,"size":[96,96],"camera_wow":view.camera_wow(),
        "eligible_regions":eligible.len(),"drawn_source_parts":drawn_parts,"retained":ready,
        "ordinary_control_changed":changed(&ordinary,&ordinary_control),
        "retained_control_changed":changed(&retained,&retained_control),
        "restored_control_changed":changed(&restored,&restored_control),
        "ordinary_retained_changed":changed(&ordinary,&retained),"restoration_changed":changed(&ordinary,&restored),
        "wmo_hidden_leaves":wmo_leaves.len(),"wmo_hidden_changed":changed(&ordinary,&wmo_hidden),
        "wmo_hidden_control_changed":changed(&wmo_hidden,&wmo_hidden_control),
        "wmo_restoration_changed":changed(&ordinary,&wmo_restored),
        "wmo_restoration_control_changed":changed(&wmo_restored,&wmo_restored_control),
        "active_hidden_control_changed":changed(&active_hidden,&active_hidden_control),
        "active_hidden_ordinary_changed":changed(&active_hidden,&wmo_hidden),
        "active_restoration_changed":changed(&ordinary,&active_restored),
        "active_restoration_control_changed":changed(&active_restored,&active_restored_control),
        "active_hidden_claimed_parts":active_hidden_stats["claimed_parts"],
        "active_replacements_before_hide":active_before,
        "active_replacements_hidden":active_hidden_stats["gpu"]["replacement_frames"],
        "active_replacements_restored":active_restored_stats["gpu"]["replacement_frames"],
        "source_owners_unchanged":true,"collision_cache_unchanged":true,"pick_unchanged":true,"room_unchanged":true,"probe_snapshot_unchanged":true});
    eprintln!("[retained-wmo-source-parity] {evidence}");
    if ordinary != retained
        || retained != retained_control
        || ordinary != restored
        || restored != restored_control
        || wmo_hidden != wmo_hidden_control
        || wmo_restored != ordinary
        || wmo_restored != wmo_restored_control
        || active_hidden != active_hidden_control
        || active_hidden != wmo_hidden
        || active_restored != ordinary
        || active_restored != active_restored_control
    {
        let folder =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out/p19-static-gx");
        std::fs::create_dir_all(&folder).unwrap();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        for (name, pixels) in [
            ("ordinary", &ordinary),
            ("retained", &retained),
            ("restored", &restored),
            ("wmo-hidden", &wmo_hidden),
            ("wmo-restored", &wmo_restored),
            ("wmo-active-hidden", &active_hidden),
            ("wmo-active-restored", &active_restored),
        ] {
            let mut ppm = b"P6\n96 96\n255\n".to_vec();
            for pixel in pixels.chunks_exact(4) {
                ppm.extend_from_slice(&pixel[..3]);
            }
            std::fs::write(folder.join(format!("wmo-{stamp}-{name}.ppm")), ppm).unwrap();
        }
        let first = ordinary
            .chunks_exact(4)
            .zip(retained.chunks_exact(4))
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .take(12)
            .map(|(i, (a, b))| serde_json::json!({"x":i%96,"y":i/96,"ordinary":a,"retained":b}))
            .collect::<Vec<_>>();
        eprintln!(
            "[retained-wmo-pixel-difference] {}",
            serde_json::json!({"folder":folder,"first_pixels":first})
        );
    }
    assert!(
        [
            &ordinary_control,
            &retained,
            &retained_control,
            &restored,
            &restored_control,
            &wmo_hidden,
            &wmo_hidden_control,
            &wmo_restored,
            &wmo_restored_control,
            &active_hidden,
            &active_hidden_control,
            &active_restored,
            &active_restored_control
        ]
        .iter()
        .all(|pixels| pixels.len() == 96 * 96 * 4)
            && ordinary.len() == 96 * 96 * 4,
        "every control must be an actual full-sized GPU readback: {evidence}"
    );
    assert!(
        active_hidden == active_hidden_control && active_hidden == wmo_hidden,
        "active hidden cache must exactly match ordinary hidden WMO: {evidence}"
    );
    assert!(
        active_restored == ordinary && active_restored == active_restored_control,
        "active restored cache must exactly match original WMO: {evidence}"
    );
    assert!(
        wmo_hidden == wmo_hidden_control,
        "hidden WMO render/render control differs: {evidence}"
    );
    assert!(
        changed(&ordinary, &wmo_hidden) > 0,
        "admitted WMO leaves must contribute actual GPU pixels: {evidence}"
    );
    assert!(
        wmo_restored == ordinary && wmo_restored == wmo_restored_control,
        "restoring actual WMO leaves must exactly restore ordinary color: {evidence}"
    );
    assert!(
        retained == retained_control,
        "retained render/render control differs: {evidence}"
    );
    assert!(
        restored == restored_control,
        "restored render/render control differs: {evidence}"
    );
    assert!(
        ordinary == retained,
        "fixed-clock retained WMO differs from original color: {evidence}"
    );
    assert!(
        ordinary == restored,
        "disabling retained WMO did not restore ordinary color: {evidence}"
    );

    // render() above deliberately settles three draws. This episode inspects
    // the first submitted draw after a hidden same-handle image replacement.
    let render_once = |view: &mut WorldView, engine: &mut Engine| {
        let previous = engine
            .renderer
            .latest_rdg_diagnostics()
            .map(|d| d.attempt_id());
        view.compose(engine).unwrap().0.render();
        let diagnostics = engine.renderer.latest_rdg_diagnostics().unwrap();
        assert!(
            diagnostics.queue_submitted() && previous != Some(diagnostics.attempt_id()),
            "the first re-entry must read a fresh submitted attempt"
        );
        engine.renderer.readback_pixels().unwrap()
    };
    let image_handles: std::collections::HashSet<_> = eligible
        .iter()
        .flat_map(|region| region.parts.iter())
        .filter(|part| part.state.drawn)
        .filter_map(|part| part.item.texture)
        .map(|texture| engine.assets.textures.get(texture).unwrap().image)
        .collect();
    assert!(
        !image_handles.is_empty(),
        "the contributing WMO must have real texture images"
    );
    let ordinary_before_image = render_once(&mut view, &mut engine);
    let before_image_warmup = view.static_gx_stats()["gpu"]["replacement_frames"]
        .as_u64()
        .unwrap();
    view.static_world.set_enabled(true);
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let pixels = render(&mut view, &mut engine);
        submitted(&engine);
        if view.static_gx_stats()["gpu"]["replacement_frames"]
            .as_u64()
            .unwrap()
            > before_image_warmup
        {
            assert_eq!(
                pixels, ordinary_before_image,
                "the old image must first warm a real retained draw"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "retained image-reentry precondition did not warm"
        );
    }
    set_wmo_visibility(&mut engine, false);
    let _hidden_before_image = render_once(&mut view, &mut engine);
    for &handle in &image_handles {
        assert!(
            engine
                .assets
                .images
                .update(
                    handle,
                    myth::resources::Image::new(
                        1,
                        1,
                        1,
                        myth::resources::ImageDimension::D2,
                        myth::resources::PixelFormat::Rgba8Unorm,
                        Some(vec![255, 0, 255, 255]),
                    )
                )
                .is_some(),
            "replace the actual same ImageHandle while its WMO is hidden"
        );
    }
    set_wmo_visibility(&mut engine, true);
    // Do not wait for retained readiness: ordinary fallback on this first draw
    // is valid, but stale copied pixels are not.
    let first_image_reentry = render_once(&mut view, &mut engine);
    view.static_world.set_enabled(false);
    let ordinary_new_image = render_once(&mut view, &mut engine);
    let ordinary_new_control = render_once(&mut view, &mut engine);
    assert_eq!(ordinary_new_image.len(), 96 * 96 * 4);
    assert_eq!(first_image_reentry.len(), ordinary_new_image.len());
    assert_eq!(
        ordinary_new_image, ordinary_new_control,
        "same new-image ordinary control must be exact"
    );
    assert!(
        changed(&ordinary_before_image, &ordinary_new_image) > 0,
        "the replaced image set must contribute actual pixels in this fixed view"
    );
    assert_eq!(
        first_image_reentry, ordinary_new_image,
        "the first submitted re-entry must sample the new same-handle images or use ordinary fallback"
    );
    assert_eq!(
        source_identities,
        identities(&engine),
        "image replacement must not change source scene owners"
    );
    assert_eq!(source_pick, pick(&view, &engine));
    cache_unchanged(&view);
    assert_eq!(
        [view.seconds, view.wall_seconds, view.scene_clock.get()],
        clocks
    );
    assert!(source_frame.same_snapshot(&light.frame.snapshot()));
    assert!(source_probes.same_snapshot(&light.probes.snapshot()));
    eprintln!(
        "[retained-wmo-image-reentry] {}",
        serde_json::json!({
            "same_image_handles_replaced":image_handles.len(),"image_replacement_size":[1,1],
            "ordinary_image_changed_pixels":changed(&ordinary_before_image,&ordinary_new_image),
            "first_submitted_reentry_changed_pixels":changed(&first_image_reentry,&ordinary_new_image),
            "ordinary_control_changed_pixels":changed(&ordinary_new_image,&ordinary_new_control),
            "source_clock":CLOCK,"source_owners_unchanged":true,"collision_cache_unchanged":true,
            "pick_unchanged":true,"light_snapshots_unchanged":true
        })
    );
    // The GX source sees the requested camera; the post-effect setup later disables MSAA.
    view.static_world.set_enabled(true);
    engine.scene_manager.active_scene_mut().unwrap()
        .edit_main_camera_bundle(|_, camera| {
            camera.set_aa_mode(myth::resources::AntiAliasingMode::MSAA(4));
        });
    let mut extractor = myth::renderer::OwnedViewExtractor::default();
    let _ = view.capture_owned_composition(&mut engine, &mut extractor).unwrap();
    assert_eq!(view.static_gx_stats()["candidate_parts"], 0);
    let _ = view.capture_owned_composition(&mut engine, &mut extractor).unwrap();
    assert!(view.static_gx_stats()["candidate_parts"].as_u64().unwrap() > 0);
    view.unload(&mut engine);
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
    fn physical_snapshot(view: &mut WorldView, engine: &Engine) -> serde_json::Value {
        use crate::runtime::camera::CameraCollision;
        use menilla_movement::{BodyAudience, BodyShape, Capsule, Vec3 as BodyVec3};
        let geometry = view.client_collision_geometry(engine).unwrap();
        let body = view.client_prepared_body_world().unwrap();
        let camera = view.client_camera_collision(engine).unwrap();
        let ground = view.client_ground_query().unwrap();
        let bits = |p: Vec3| p.to_array().map(f32::to_bits);
        let mut queries = Vec::new();
        for audience in [
            BodyAudience::Terrain,
            BodyAudience::WmoWalk,
            BodyAudience::M2,
        ] {
            let center = geometry
                .meshes
                .iter()
                .filter(|m| m.audience == audience)
                .find_map(|m| match &m.shape {
                    BodyShape::Triangles(t) => t
                        .first()
                        .map(|t| t.iter().copied().map(Vec3::from).sum::<Vec3>() / 3.),
                    BodyShape::ConvexHull(p) => (!p.is_empty())
                        .then(|| p.iter().copied().map(Vec3::from).sum::<Vec3>() / p.len() as f32),
                });
            let Some(center) = center else { continue };
            for (from, movement) in [
                (center + Vec3::Y * 10., Vec3::NEG_Y * 20.),
                (center + Vec3::X * 10. + Vec3::Y, Vec3::NEG_X * 20.),
            ] {
                let hit = body.cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(from.to_array()),
                    BodyVec3::from_array(movement.to_array()),
                    0.01,
                );
                queries.push(serde_json::json!({"audience":format!("{audience:?}"),"from":bits(from),"movement":bits(movement),
                    "body":hit.map(|h|(h.entity,h.distance.to_bits(),h.collision_distance.to_bits(),h.point1.to_array().map(f32::to_bits),h.normal1.to_array().map(f32::to_bits))),
                    "camera":camera.cast_camera(from,movement,false).map(f32::to_bits),
                    "camera_water":camera.cast_camera(from,movement,true).map(f32::to_bits),
                    "pick":camera.ray_pick(from,movement.normalize(),movement.length()).map(f32::to_bits),
                    "ground":ground.cast_hit(from+view.origin,30.).map(|h|(h.height.to_bits(),bits(h.normal))),
                    "outdoors":ground.entity_outdoors(from+view.origin)}));
            }
        }
        for kind in ["body", "camera", "ground"] {
            assert!(
                queries.iter().any(|q| !q[kind].is_null()),
                "authored {kind} probes must hit real geometry"
            );
        }
        serde_json::json!({"fingerprint":body.fingerprint(),"camera_faces":camera.counts,"queries":queries})
    }
    fn reach_rooms(job: &mut ClientWorldLoad, view: &mut WorldView, engine: &mut Engine) {
        let deadline = Instant::now() + Duration::from_secs(180);
        while job.rooms.is_none() {
            // One real publication boundary per call exposes the rooms request
            // before its result can be applied, independently of worker speed.
            assert!(!job.tick_budget(engine, view, Duration::ZERO).unwrap());
            assert!(
                Instant::now() < deadline,
                "initial rooms request did not arrive"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(job.finishing, 1);
        assert_eq!(job.progress.ready, job.progress.total);
        assert!(!job.progress.complete);
        assert!(job.atmosphere.is_none() && view.atmosphere.is_none());
    }
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let mut synchronous = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    let sync_publication_profile = synchronous.placement_profile();
    let sync_physical = physical_snapshot(&mut synchronous, &engine);
    let sync_prop_lights = synchronous.rooms.prop_light_snapshot();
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

    // Cancel the actual new rooms owner too: its pending/queued CPU snapshot
    // never publishes into the next scene, and the window owner never joins it.
    let (mut canceled_rooms, mut rooms_job) =
        WorldView::begin_client_load_at(&mut engine, options(), CLOCK).unwrap();
    let old_rooms_scene = canceled_rooms.scene_handle;
    let rooms_cancellation = rooms_job.cancel.clone();
    let prior_ground = canceled_rooms.rooms.ground_query().unwrap();
    reach_rooms(&mut rooms_job, &mut canceled_rooms, &mut engine);
    assert!(
        Arc::ptr_eq(&prior_ground, &canceled_rooms.rooms.ground_query().unwrap()),
        "rooms preparation must retain the last accepted query until publication"
    );
    let rooms_drop_started = Instant::now();
    drop(rooms_job);
    let rooms_drop_ms = rooms_drop_started.elapsed().as_secs_f64() * 1000.;
    assert!(
        rooms_drop_ms < 1000.,
        "cancel must not join rooms preparation: {rooms_drop_ms}ms"
    );
    assert!(rooms_cancellation.load(Ordering::Relaxed));
    canceled_rooms.unload(&mut engine);
    assert!(engine.scene_manager.get_scene(old_rooms_scene).is_none());

    let (mut asynchronous, mut job) =
        WorldView::begin_client_load_at(&mut engine, options(), CLOCK).unwrap();
    let active = asynchronous.scene_handle;
    reach_rooms(&mut job, &mut asynchronous, &mut engine);
    // Keep the real worker's completed snapshot behind its ordinary result
    // channel while an actual body-query publication changes the hull epoch.
    let prepared = job
        .rooms
        .take()
        .unwrap()
        .recv_timeout(Duration::from_secs(180))
        .expect("actual initial rooms preparation result")
        .unwrap();
    let (source, hulls) = asynchronous.rooms.rebuild_inputs();
    let replacement_hulls = Arc::new(hulls.flatten());
    let replacement_ground = Arc::new(
        menilla_assets::source_wmo_portal::SourceGroundQuery::with_body_hulls(
            source,
            &replacement_hulls,
        ),
    );
    asynchronous
        .rooms
        .publish_prepared_body_hulls(replacement_hulls, replacement_ground.clone());
    assert!(!Arc::ptr_eq(&asynchronous.rooms.rebuild_inputs().1, &hulls));
    let (sender, receiver) = mpsc::sync_channel(1);
    sender
        .send(Ok(prepared))
        .unwrap_or_else(|_| panic!("rooms result receiver was dropped"));
    job.rooms = Some(receiver);
    assert!(
        !job.tick_budget(&mut engine, &mut asynchronous, Duration::ZERO)
            .unwrap()
    );
    assert_eq!(job.finishing, 1);
    assert!(job.rooms.is_none() && job.atmosphere.is_none());
    assert!(!job.progress.complete && asynchronous.atmosphere.is_none());
    assert!(
        Arc::ptr_eq(
            &replacement_ground,
            &asynchronous.rooms.ground_query().unwrap()
        ),
        "a stale rooms result must not replace the later accepted body query"
    );
    // An actual newer static collision publication invalidates only the
    // captured collision epoch. Rooms/source/body tokens still match, so this
    // catches a partial rooms commit before discovering stale collision data.
    reach_rooms(&mut job, &mut asynchronous, &mut engine);
    let stale_collision = job
        .rooms
        .take()
        .unwrap()
        .recv_timeout(Duration::from_secs(180))
        .unwrap()
        .unwrap();
    let inputs = asynchronous
        .client_static_collision_inputs(&engine)
        .unwrap();
    let source = asynchronous.rooms.source_snapshot();
    let mut chain = Chain::open(&options().data).unwrap();
    assert!(
        asynchronous.publish_client_static_collision(inputs.prepare(&mut chain, source).unwrap())
    );
    let accepted_epoch = asynchronous.client_static_collision_revision();
    let accepted_ground = asynchronous.rooms.ground_query().unwrap();
    let accepted_generation = asynchronous.rooms.stats()["residency_generation"].clone();
    let accepted_stats = asynchronous.client_collision_stats();
    let (sender, receiver) = mpsc::sync_channel(1);
    sender
        .send(Ok(stale_collision))
        .unwrap_or_else(|_| panic!("collision result receiver was dropped"));
    job.rooms = Some(receiver);
    assert!(
        !job.tick_budget(&mut engine, &mut asynchronous, Duration::ZERO)
            .unwrap()
    );
    assert_eq!(job.finishing, 1);
    assert!(job.rooms.is_none() && job.atmosphere.is_none() && !job.progress.complete);
    assert_eq!(
        asynchronous.client_static_collision_revision(),
        accepted_epoch
    );
    assert_eq!(
        asynchronous.rooms.stats()["residency_generation"],
        accepted_generation,
        "stale collision must reject rooms too, before any generation publication"
    );
    assert!(Arc::ptr_eq(
        &accepted_ground,
        &asynchronous.rooms.ground_query().unwrap()
    ));
    let rejected_stats = asynchronous.client_collision_stats();
    assert_eq!(
        rejected_stats.static_body_builds,
        accepted_stats.static_body_builds
    );
    assert_eq!(
        rejected_stats.static_camera_builds,
        accepted_stats.static_camera_builds
    );
    finish(&mut job, &mut asynchronous, &mut engine);
    #[cfg(feature = "ui")]
    {
        let prepared = asynchronous
            .client_minimap_interior()
            .expect("initial minimap must match the epoch after static collision publication");
        let synchronous_minimap = ui::minimap::Interior::from_environment(
            asynchronous.environment_source(),
            asynchronous.origin_wow(),
        )
        .unwrap();
        assert!(prepared.evidence()["room_count"].as_u64().unwrap() > 0);
        assert_eq!(prepared.evidence(), synchronous_minimap.evidence());
    }
    eprintln!(
        "WORLD_PLACEMENT_PROFILE {}",
        serde_json::json!({
            "synchronous":sync_publication_profile,"asynchronous":asynchronous.placement_profile()
        })
    );
    let prop_light_counts = asynchronous.rooms.prepared_prop_light_counts();
    assert!(prop_light_counts[0] > 0, "real source worker must accept at least one WMO prop-light packet");
    let prop_light_entries = asynchronous.rooms.prepared_prop_light_entries();
    assert!(prop_light_entries > 0, "worker acceptance must contain real MODD lighting entries");
    assert_eq!(asynchronous.rooms.prop_light_snapshot(), sync_prop_lights,
        "all original MODD indices, SRT bits, room groups and MOLR words must match legacy");
    let source = asynchronous.wmo_sources.values().next().unwrap().clone();
    asynchronous.rooms.assert_prop_light_worker_fallbacks(source, &mut asynchronous.chain);
    eprintln!("WMO_PROP_LIGHT_WORKER {}", serde_json::json!({
        "accepted":prop_light_counts[0],"fallback":prop_light_counts[1],
        "accepted_prop_entries":prop_light_entries,
        "all_fields_bit_equal":true,"unknown_and_edited_raw_fallback":true,"srt_drift_fallback":true,"new_publication_fallback":true}));
    let progress = job.progress();
    drop(job);
    let wait = Instant::now();
    while Arc::strong_count(&cancellation) > 1 || Arc::strong_count(&rooms_cancellation) > 1 {
        assert!(
            wait.elapsed() < Duration::from_secs(30),
            "canceled source worker did not leave its bounded send/decode"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(engine.scene_manager.active_handle(), Some(active));
    assert!(engine.scene_manager.get_scene(old_scene).is_none());
    assert!(engine.scene_manager.get_scene(old_rooms_scene).is_none());
    let prepared_stats = asynchronous.client_collision_stats();
    assert!(prepared_stats.static_body_builds > 0 && prepared_stats.static_camera_builds > 0);
    assert_eq!(
        physical_snapshot(&mut asynchronous, &engine),
        sync_physical,
        "initial worker must preserve actual body fingerprint and camera/body/down query results"
    );
    let consumed_stats = asynchronous.client_collision_stats();
    assert_eq!(
        consumed_stats.static_body_builds, prepared_stats.static_body_builds,
        "first walking consumer must use the worker's resident body world"
    );
    assert_eq!(
        consumed_stats.static_camera_builds, prepared_stats.static_camera_builds,
        "first camera consumer must use the worker's resident camera world"
    );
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
        serde_json::json!({"source_clock":CLOCK,"sync_control_changed":changed(&sync_pixels,&sync_control),"async_control_changed":changed(&async_pixels,&async_control),"route_changed":changed(&sync_pixels,&async_pixels),"meshes":sync_payload.nodes.len(),"geometries":sync_payload.geometries.len(),"materials":sync_payload.materials.len(),"images":sync_payload.images.len(),"cancel_drop_ms":drop_ms,"rooms_cancel_drop_ms":rooms_drop_ms,"stale_rooms_snapshot_rejected":true,"rooms_retry_completed":true,"load":progress})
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
                        &mut SourcePublisher::new(&sender, &cancel),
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
                        prepared_prop_lights: None,
                        placement: Placement {
                            wmo: false,
                            ground_shadow: None,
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


#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and existing headless world fixture; census only"]
fn installed_static_m2_prop_eligibility_census() {
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(96, 96, None)).unwrap();
    let mut view = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    view.static_world.set_enabled(false);
    settle_view(&mut view, &mut engine);
    let chain = Chain::open(&view.options.data).expect("installed read-only source chain");
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let census = view.rooms.static_prop_eligibility_census(scene, &chain, view.origin);
    assert!(census["counts"]["loaded_wmo_prop_bindings"].as_u64().unwrap() > 0,
        "the installed world fixture must contain actual MODD bindings: {census}");
    assert!(census["counts"]["loaded_prop_source_batches"].as_u64().unwrap() > 0,
        "the installed fixture must enumerate real published M2 batches");
    assert!(census["counts"]["source_correspondence_proven_bindings"].as_u64().unwrap() > 0,
        "at least one actual MODD/published/source payload correspondence must be proved: {census}");
    eprintln!("STATIC_M2_PROP_CENSUS {census}");
    view.unload(&mut engine);
}


#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU"]
fn installed_northshire_stormwind_prop_groups_sleep_and_wake_with_the_camera() {
    use menilla_assets::surface_material::WowSurfaceMaterial;

    fn face(view: &mut WorldView, engine: &mut Engine, eye: [f32; 3], target: [f32; 3]) {
        let direction = (wow_to_myth(target) - wow_to_myth(eye)).normalize();
        let rotation = Quat::from_mat4(&Mat4::look_to_rh(Vec3::ZERO, direction, Vec3::Y).inverse());
        view.set_client_camera(engine, eye, rotation).unwrap();
        engine.update(0.);
        // Exercise the world's actual camera/PVS, model and light publication at fixed residency.
        // Give existing ground-shade ramps time to settle before checking the next steady frame.
        view.publish_light(engine, 2.).unwrap();
    }

    fn leaves(scene: &Scene, root: NodeHandle) -> Vec<NodeHandle> {
        let mut stack = vec![root];
        let mut out = Vec::new();
        while let Some(node) = stack.pop() {
            stack.extend_from_slice(scene.node(node).unwrap().children());
            if scene.mesh(node).is_some() {
                out.push(node);
            }
        }
        out
    }

    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(160, 100, None)).unwrap();
    let mut view = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    view.set_client_farclip(350.).unwrap();
    view.set_client_follow_camera_lens(&mut engine, 1.6, 0.1, true).unwrap();
    // Two chairs in Stormwind's authored group 292 lie at 105.2 yards elevation.
    let northshire = [-8949.95, -132.49, 92.09];
    let hall = [-8785.7, 427.8, 107.0];
    let chair = [-8782.5, 430.4, 105.8];
    face(&mut view, &mut engine, northshire, hall);
    // Cross the normal world/engine frame boundary before reading the steady work list.
    view.update(&mut engine, 1. / 60.).unwrap();
    engine.update(1. / 60.);
    view.update(&mut engine, 1. / 60.).unwrap();
    let (visited, total, grouped, groups) = view.rooms.wmo_prop_schedule_counts();
    #[cfg(not(target_arch = "wasm32"))]
    {
        let scene = engine.scene_manager.get_scene_mut(view.scene_handle).unwrap();
        let mut order_anchors = HashMap::new();
        let mut visible_rows = 0;
        let mut rows = 0;
        for bindings in scene.behavior_instances().filter_map(|instance| {
            (instance.logic() as &dyn std::any::Any)
                .downcast_ref::<menilla_assets::source_order_metadata::Bindings>()
        }).filter(|bindings| !bindings.batches().is_empty()) {
            let active = order_anchors.entry((bindings.root(), bindings.parent_key())).or_insert(false);
            let visible = bindings.batches().iter()
                .filter(|batch| scene.node(batch.node).is_some_and(|node| node.visible)).count();
            rows += bindings.batches().len();
            visible_rows += visible;
            *active |= visible > 0;
        }
        let active_anchors = order_anchors.values().filter(|&&active| active).count();
        let atmosphere = view.atmosphere.as_mut().unwrap();
        let (camera, order) = atmosphere.prepare_owned_order(scene, &engine.assets).unwrap();
        let frozen = order.freeze(&scene.publish_frame(), camera).unwrap();
        assert_eq!(frozen.anchor_count(), order_anchors.len());
        assert_eq!(frozen.sampled_anchor_count(), active_anchors);
        assert!(active_anchors < order_anchors.len());
        eprintln!("Northshire source order: {active_anchors}/{} anchors with a visible batch, {visible_rows}/{rows} visible rows", order_anchors.len());
    }
    assert!(groups > 0 && grouped > groups && visited < total && total - visited <= grouped,
        "Northshire must omit sleeping members from the actual work list: {visited}/{total}, {grouped} in {groups} groups");
    // Restrict witnesses to the authored Stormwind MODF and to roots owned by this optimization.
    let city = &view.placements[&(true, 10047)];
    let hidden: Vec<_> = city.colliders.iter().map(|(root, _)| *root)
        .filter(|&root| view.rooms.is_grouped_wmo_prop(root)
            && !view.rooms.effect_policy(root).unwrap().visible)
        .collect();
    assert!(!hidden.is_empty(), "the loaded city must contain hidden grouped MODDs");
    let hidden_effects: Vec<_> = city.colliders.iter().filter_map(|(root, path)| {
        if !view.rooms.is_grouped_wmo_prop(*root) || view.rooms.effect_policy(*root)?.visible {
            return None;
        }
        let model = &view.models.get(&path.to_ascii_lowercase())?.model;
        (!model.particle_emitters.is_empty() || !model.ribbon_emitters.is_empty())
            .then_some(*root)
    }).collect();
    assert!(!hidden_effects.is_empty(), "the room gate must cover real authored effect hosts");

    face(&mut view, &mut engine, hall, chair);
    let visible_effect = hidden_effects.into_iter().find(|&root| {
        view.rooms.effect_policy(root).is_some_and(|p| p.visible && p.alpha > 0.)
    }).expect("entering the city must wake an effect host on the current camera publication");
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let (root, leaf, slot) = hidden.into_iter().find_map(|root| {
        if !view.rooms.effect_policy(root)?.visible { return None; }
        let slot = view.lights.probe_slot(&format!("menilla-model-{root:?}"))?;
        let leaf = leaves(scene, root).into_iter().find(|&node| {
            let mesh = scene.mesh(node).unwrap();
            if !mesh.visible || !scene.node(node).unwrap().visible { return false; }
            let Some(material) = engine.assets.materials.get(mesh.material) else { return false };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else { return false };
            let flags = surface.model_flags();
            ((flags.z > 0.5 && flags.x <= 0.5) || surface.sun_scale().x >= 1.5)
                && ((surface.source_tag() >> 6) & 0x1fff) == u32::from(slot)
        })?;
        Some((root, leaf, slot))
    }).expect("the first frame in Stormwind must wake a real grouped prop with a visible probe-lit mesh");
    view.rooms.assert_probe_owners(scene, &engine.assets, &view.lights);
    let probe_row = |view: &WorldView| {
        let table = view.lights.bindings().probes.snapshot();
        let start = usize::from(slot) * 7 * 16;
        table.bytes()[start..start + 7 * 16].to_vec()
    };
    let probe = probe_row(&view);
    let holder = format!("menilla-model-{root:?}");

    face(&mut view, &mut engine, northshire, hall);
    view.publish_light(&mut engine, 0.).unwrap();
    assert_eq!(view.rooms.wmo_prop_schedule_counts(), (visited, total, grouped, groups));
    assert!(!view.rooms.effect_policy(root).unwrap().visible);
    assert!(!view.rooms.effect_policy(visible_effect).unwrap().visible);
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    assert!(!scene.node(leaf).unwrap().visible || !scene.mesh(leaf).unwrap().visible);
    assert_eq!(view.lights.probe_slot(&holder), Some(slot));
    assert_eq!(probe_row(&view), probe);

    face(&mut view, &mut engine, hall, chair);
    assert!(view.rooms.effect_policy(root).unwrap().visible);
    let effect = view.rooms.effect_policy(visible_effect).unwrap();
    assert!(effect.visible && effect.alpha > 0.);
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    assert!(scene.node(leaf).unwrap().visible && scene.mesh(leaf).unwrap().visible);
    assert_eq!(view.lights.probe_slot(&holder), Some(slot));
    assert_eq!(probe_row(&view), probe);
    view.rooms.assert_probe_owners(scene, &engine.assets, &view.lights);
    eprintln!("Northshire steady visits {visited}/{total}; {grouped} grouped MODDs in {groups} regions; Stormwind witness {root:?}, probe {slot}");
    view.unload(&mut engine);
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU"]
fn northshire_turn_publishes_outdoor_placement_fades() {
    use menilla_assets::surface_material::WowSurfaceMaterial;
    use std::collections::BTreeMap;

    // Two successive updates from the fixed-player Northshire route, ticks 11039/11040.
    let samples = [
        ([-8947.621, -145.99678, 92.08963], [0.018737853, 0.90025216, -0.4349655]),
        ([-8947.104, -145.99763, 92.08963], [-0.015763996, 0.9003091, -0.43496555]),
    ];
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(160, 100, None)).unwrap();
    let mut view = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    view.set_client_farclip(350.).unwrap();
    view.set_client_follow_camera_lens(&mut engine, 1.6, 0.1, true).unwrap();
    let mut owners = HashMap::new();
    for (&(wmo, _), placement) in &view.placements {
        let kind = if view.rooms.is_outdoor_region_root(placement.root) {
            "regional MDDF"
        } else if wmo {
            "WMO"
        } else {
            "ordinary MDDF"
        };
        owners.insert(placement.root, kind);
        if wmo {
            for (child, _) in &placement.colliders {
                if *child != placement.root { owners.insert(*child, "WMO doodad"); }
            }
        }
    }
    let mut previous: HashMap<_, (Vec4, Vec<u8>, u64)> = HashMap::new();
    let mut counts: BTreeMap<_, [usize; 3]> = BTreeMap::new();
    let mut previous_rows: Option<Vec<u8>> = None;
    let mut changed_rows = 0;
    for (eye, forward) in samples {
        let direction = wow_to_myth(forward).normalize();
        let rotation = Quat::from_mat4(&Mat4::look_to_rh(Vec3::ZERO, direction, Vec3::Y).inverse());
        view.set_client_camera(&mut engine, eye, rotation).unwrap();
        engine.update(0.);
        view.publish_light(&mut engine, 0.).unwrap();
        let frame = view.lights.bindings().frame.snapshot();
        let rows = &frame.bytes()[menilla_assets::source_light_gpu::SOURCE_FRAME_ROWS * 16..];
        if let Some(previous) = &previous_rows {
            assert_eq!(previous.len(), rows.len());
            changed_rows = previous.chunks_exact(4).zip(rows.chunks_exact(4))
                .filter(|(old, new)| old != new).count();
        }
        previous_rows = Some(rows.to_vec());
        let projection = view.client_camera_projection(&engine, (160, 100)).unwrap();
        let frustum = myth::scene::camera::Frustum::from_matrix(projection.view_projection);
        let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
        let mut draws = HashMap::new();
        for (node, mesh) in scene.meshes.iter() {
            let mut owner = None;
            let mut parent = Some(node);
            let mut visible = mesh.visible;
            while let Some(current) = parent {
                owner = owner.or_else(|| owners.get(&current).copied());
                let current = scene.node(current).unwrap();
                visible &= current.visible;
                parent = current.parent();
            }
            let in_view = visible && engine.assets.geometries.get(mesh.geometry).is_some_and(|geometry| {
                scene.world_transform(node).is_some_and(|world|
                    frustum.intersects_aabb(&geometry.bounding_box.transform(&world)))
            });
            let entry = draws.entry(mesh.material).or_insert((owner.unwrap_or("other"), false));
            entry.1 |= in_view;
        }
        for (handle, (owner, in_view)) in draws {
            let Some(material) = engine.assets.materials.get(handle) else { continue };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else { continue };
            let value = surface.effective_instance();
            let revision = surface.publication_gate().idle_revision().unwrap();
            let mut bytes = Vec::new();
            material.with_uniform_bytes(&mut |source| bytes.extend_from_slice(source));
            if let Some((old_value, old_bytes, old_revision)) = previous.get(&handle) {
                if value != *old_value {
                    let counts = counts.entry(owner).or_default();
                    counts[0] += 1;
                    counts[1] += usize::from(in_view);
                    counts[2] += usize::from(*old_revision != revision);
                    assert_eq!(old_value.truncate(), value.truncate(), "an instance changed RGB: {owner}");
                    if owner == "regional MDDF" && 0. < old_value.w && old_value.w < 1.
                        && 0. < value.w && value.w < 1. {
                        assert!(surface.has_placement_alpha());
                        assert_eq!(*old_revision, revision);
                        assert_eq!(old_bytes, &bytes);
                    }
                }
            }
            previous.insert(handle, (value, bytes, revision));
        }
    }
    eprintln!("Northshire adjacent turn: changed instance alphas, in-frustum owners, material revisions {counts:?}");
    let [region_changes, region_in_view, revised] = counts["regional MDDF"];
    assert!(region_changes > 0 && region_in_view < region_changes && revised < region_changes);
    assert!(changed_rows > 0 && changed_rows <= region_changes);
    eprintln!("Published {changed_rows} changed placement alpha values in {} bytes",
        previous_rows.unwrap().len());
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU"]
fn map_lamppost_pose_matches_independent_globals_and_facing() {
    use menilla_assets::{InstanceAdmission, load_doodad_model_with_lighting};
    use myth::resources::{AntiAliasingMode, ToneMappingMode};
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(128, 128, None)).unwrap();
    let chain = Chain::open(&data()).unwrap();
    let model = load_doodad_model_with_lighting(&chain,
        r"World\Azeroth\Elwynn\PassiveDoodads\LampPost\LampPost.mdx", &engine.assets, &[], None).unwrap();
    let extent = (model.bounds_max - model.bounds_min).length().max(1.);
    let center = (model.bounds_max + model.bounds_min) * 0.5;
    let mut runs = Vec::new();
    for combined in [false, true] {
        let handle = engine.scene_manager.create_scene();
        engine.scene_manager.set_active(handle);
        let scene = engine.scene_manager.get_scene_mut(handle).unwrap();
        scene.set_background_color(0.02, 0.14, 0.25);
        scene.tone_mapping.set_mode(ToneMappingMode::Linear);
        scene.bloom.set_enabled(false);
        scene.ssao.set_enabled(false);
        scene.ssgi.set_enabled(false);
        let mut camera = Camera::new_orthographic(extent * 0.59, 1., 0.01, extent * 20.);
        camera.set_aa_mode(AntiAliasingMode::None);
        let eye = scene.add_camera(camera);
        scene.active_camera = Some(eye);
        let parent = scene.create_node_with_name("map placement");
        let (root, _) = model.instantiate_for_runtime(scene, &engine.assets).unwrap();
        scene.attach(root, parent);
        let clock = SharedSceneClock::default();
        let admission = InstanceAdmission::default();
        if combined {
            model.attach_map_placement_runtime(scene, &engine.assets, root, eye, clock.clone(), admission.clone()).unwrap();
        } else {
            model.attach_runtime_with_deferred_pipeline(scene, &engine.assets, root, eye, clock.clone(),
                ModelAnimationKind::PlacedDoodad, admission.clone()).unwrap();
        }
        let names: Vec<_> = scene.behavior_instances().map(|b| b.metadata().id.as_str()).collect();
        assert!(names.iter().any(|n| n.starts_with("menilla-global-sequences-")));
        assert!(names.iter().any(|n| n.starts_with("wow-palette-source-")));
        assert_eq!(names.iter().any(|n| n.starts_with("wow-palette-facing-")), !combined);
        let mut bones = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if scene.name(node).is_some_and(|name| name.starts_with("m2_bone_")) { bones.push(node); }
            stack.extend_from_slice(scene.node(node).unwrap().children());
        }
        assert!(!bones.is_empty());
        let mut frames = Vec::new();
        for (i,(time,visible,turn)) in [(0.,true,0.),(0.22,true,0.4),(0.72,false,0.8),(1.28,true,1.0),(1.95,true,0.25)].into_iter().enumerate() {
            clock.set(time);
            admission.set_pose_admitted(visible);
            let scene = engine.scene_manager.get_scene_mut(handle).unwrap();
            if i == 4 {
                assert!(menilla_assets::billboard::installed_camera(scene,root).is_some());
                menilla_assets::billboard::claim_source_pose_palette_with_admission(scene,root,Some(admission.clone())).unwrap();
                for prefix in ["menilla-global-sequences-", "wow-palette-source-", "wow-palette-facing-"] {
                    assert!(scene.behavior_instances().any(|b| b.metadata().id.starts_with(prefix)));
                }
            }
            let rotation = Quat::from_rotation_y(turn);
            let scale = if i == 0 { Vec3::ONE } else { Vec3::new(-1., 1.1, 0.9) };
            scene.edit_node(parent).set_rotation(rotation).set_scale_xyz(scale.x,scale.y,scale.z);
            scene.edit_node(root).set_visible(visible);
            if i == 2 { scene.edit_node(bones[0]).set_rotation(Quat::from_rotation_z(0.25)); }
            let aim = rotation * (scale * center);
            let position = aim + Vec3::new(0.5 + turn, 0.35, 1.).normalize() * (extent * 2.);
            let camera = Mat4::look_at_rh(position,aim,Vec3::Y).inverse();
            scene.edit_node(eye).set_position_vec(position).set_rotation(Quat::from_mat4(&camera));
            engine.update(1./60.);
            let scene = engine.scene_manager.get_scene(handle).unwrap();
            let pose: Vec<_> = bones.iter().map(|&joint| {
                let n = scene.node(joint).unwrap();
                (n.transform.position,n.transform.rotation,n.transform.scale,n.transform.local_affine_override(),
                    scene.world_transform(joint).unwrap())
            }).collect();
            for _ in 0..3 { assert!(engine.render_active_scene()); }
            let pixels = engine.renderer.readback_pixels().unwrap();
            assert_eq!(pixels.len(),128*128*4);
            frames.push((pose,pixels));
        }
        assert_ne!(frames[0].0,frames[3].0);
        for i in [0,3] {
            assert!(frames[i].1.chunks_exact(4).zip(frames[2].1.chunks_exact(4))
                .filter(|(shown,hidden)| shown != hidden).count() > 20, "lamp must draw at stage {i}");
        }
        runs.push(frames);
    }
    for (i,(left,right)) in runs[0].iter().zip(&runs[1]).enumerate() {
        assert_eq!(left.0,right.0,"pose at stage {i}");
        assert!(left.1 == right.1,"rendered pixels at stage {i}");
    }
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU"]
fn installed_outdoor_region_owns_rigid_mddfs_outside_frame_bindings() {
    use crate::runtime::source_doodads::doodad_fade_alpha;
    use crate::runtime::source_picking::{PickRay, PickState, PublishedStaticModel};
    use menilla_assets::{model_material::ShadeSelector, surface_material::WowSurfaceMaterial};
    use myth::resources::{AlphaMode, RenderableMaterialTrait};

    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(96, 96, None)).unwrap();
    let mut view = WorldView::load_client_at(&mut engine, options(), CLOCK).unwrap();
    view.static_world.set_enabled(true);
    view.static_world.set_outdoor_enabled(false);
    settle_view(&mut view, &mut engine);
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let empty_world = crate::runtime::camera::collision::CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let mut region_roots = 0;
    let mut frame_roots = 0;
    let eye = wow_to_myth(view.camera_wow());
    let ground = view.rooms.prepared().unwrap();
    let mut never_fade = 0;
    let (mut gone, mut feather, mut steady) = (0, 0, 0);
    let mut checked_ground = [[0usize; 2]; 2];
    let mut opaque_region_leaves = std::collections::HashSet::new();
    let mut hidden_witness = None;
    let mut witness = None;

    for (&(wmo, _), placement) in &view.placements {
        if wmo {
            continue;
        }
        let root = placement.root;
        let model = &view.models[&placement.model_keys[0]].model;
        let source = placement.source_transform;
        let position = Vec3::from_array(source.translation);
        let absolute = Affine3A::from_scale_rotation_translation(
            Vec3::from_array(source.scale), Quat::from_array(source.rotation), position,
        );
        let (radius, center) = menilla_assets::source_world_lights::m2_fade(&model.authored_bounds, source.scale[0]);
        let offset = absolute.transform_point3(center) - eye;
        let alpha = doodad_fade_alpha(radius, offset.x.hypot(offset.z));
        let ordinary = view.rooms.is_frame_model_binding(root);
        let regional = view.rooms.is_outdoor_region_root(root);
        assert_ne!(ordinary, regional, "MDDF must have exactly one publication owner: {}", model.path);
        frame_roots += usize::from(ordinary);
        if regional {
            region_roots += 1;
            assert!(model.source_static_cell_eligible());
            assert!(placement.colliders.iter().any(|(owner, _)| *owner == root));
            if radius > 7. {
                never_fade += 1;
            } else if alpha == 0. {
                gone += 1;
            } else if alpha == 1. {
                steady += 1;
            } else {
                feather += 1;
            }
        }
        let at = myth_to_wow(position);
        let tile_loaded = view.tiles.contains_key(&benilla_formats::world_to_tile(at[0], at[1]));
        let shadow = ground.sample_ground_shadow(position).unwrap();
        let shade = if shadow { ShadeSelector::Shaded } else { ShadeSelector::Matte };
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let part = scene.node(node).unwrap();
            stack.extend_from_slice(part.children());
            let Some(mesh) = scene.mesh(node) else { continue };
            let Some(raw) = crate::runtime::source_batch_index(scene, node).and_then(|i| model.source_batch(i)) else {
                continue;
            };
            let material = engine.assets.materials.get(mesh.material).unwrap();
            let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
            if tile_loaded && part.visible && mesh.visible {
                assert_eq!(surface.uniforms().sun_scale.x, shade.value(), "ADT shade at spawn: {}", model.path);
                checked_ground[usize::from(regional)][usize::from(shadow)] += 1;
            }
            if !regional {
                continue;
            }
            assert_eq!(part.visible, alpha > 0., "outdoor leaf distance gate: {}", model.path);
            if alpha == 1. && mesh.visible {
                opaque_region_leaves.insert(node);
            }
            if alpha > 0. {
                assert!((surface.effective_instance().w - alpha).abs() < 0.0001, "outdoor leaf alpha: {}", model.path);
                let mode = if alpha < 1. { AlphaMode::Blend } else if raw.blend == benilla_formats::ModelBlend::AlphaTest {
                    AlphaMode::Mask
                } else { AlphaMode::Opaque };
                assert_eq!(surface.settings().alpha_mode, mode, "outdoor pipeline: {}", model.path);
                assert!(surface.settings().depth_write, "placed model fade contract: {}", model.path);
            }

            if alpha == 1. || (alpha == 0. && hidden_witness.is_some()) || (alpha > 0. && witness.is_some())
                || !mesh.cast_shadows || raw.no_hit_test || !menilla_assets::source_pick::occludes_pick(true, raw.blend) {
                continue;
            }
            let world = crate::runtime::source_visibility::live_world(scene, node).unwrap();
            let Some(ray) = raw.indices.chunks_exact(3).find_map(|tri| {
                let vertex = |i: u32| world.transform_point3(menilla_assets::wow_to_myth(raw.positions[i as usize]));
                let (a, b, c) = (vertex(tri[0]), vertex(tri[1]), vertex(tri[2]));
                let normal = (b - a).cross(c - a).try_normalize()?;
                Some(PickRay { origin: (a + b + c) / 3. + normal * 0.25, direction: -normal })
            }) else { continue };
            let isolated = PickState::default().pick_source(
                scene, ray, &empty_world, [], [], [PublishedStaticModel { root, model }],
            );
            if alpha == 0. {
                assert!(isolated.world_distance.is_none(), "fully faded MDDF occluded picking: {}", model.path);
                hidden_witness = Some((&model.path, root, node, ray, model));
            } else if let Some(distance) = isolated.world_distance.filter(|d| *d <= 0.26) {
                witness = Some((ray, distance, &model.path));
            }
        }
    }
    assert_eq!((region_roots, frame_roots, never_fade), (4725, 162, 900));
    assert_eq!((gone, feather, steady), (3499, 108, 218));
    assert!(checked_ground.iter().all(|owner| owner.iter().sum::<usize>() > 0));
    assert!(checked_ground[1].iter().all(|&n| n > 0));
    let (feather_ray, distance, path) = witness.expect("shadow-casting feather-band leaf with a pickable triangle");
    let mut picker = crate::presentation::actors::ClientPicking::default();
    let hit = view.client_pick_ray(&engine, &mut picker, feather_ray, [], |_| None).unwrap();
    assert!(hit.world_distance.is_some_and(|d| d <= distance + 0.01), "public world pick lost {path}");
    // Prove the hidden ray would hit real geometry if the leaf leaked into picking.
    let (hidden_path, root, node, ray, model) = hidden_witness.expect("fully faded pickable leaf");
    let scene = engine.scene_manager.get_scene_mut(view.scene_handle).unwrap();
    scene.edit_node(node).set_visible(true);
    let unmasked = PickState::default().pick_source(
        scene, ray, &empty_world, [], [], [PublishedStaticModel { root, model }],
    );
    scene.edit_node(node).set_visible(false);
    assert!(unmasked.world_distance.is_some_and(|d| d <= 0.26), "hidden witness geometry: {hidden_path}");
    eprintln!("outdoor_region MDDF roots={region_roots}, ordinary MDDF bindings={frame_roots}, never-fade={never_fade}, faders gone/feather/steady={gone}/{feather}/{steady}, ground (matte, shaded) per owner={checked_ground:?}, pick={path}, faded pick={hidden_path}");
    assert_outdoor_gx_replacement(&mut view, &mut engine, &opaque_region_leaves, feather_ray);
    let scene_handle = view.scene_handle;
    view.unload(&mut engine);
    assert!(engine.scene_manager.get_scene(scene_handle).is_none());
}

/// The source bake quiet window and GPU readiness advance independently.
/// Read back matching submissions, including fallbacks, to complete queued GPU work.
fn outdoor_gx_frame(view: &mut WorldView, engine: &mut Engine, expected_outdoor: usize) -> (Vec<u8>, u64, u64) {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut matching_submissions = 0;
    let mut waiting_for_bake = 0;
    loop {
        let before = view.static_gx_stats()["gpu"]["replacement_frames"].as_u64().unwrap();
        let previous = engine.renderer.latest_rdg_diagnostics().map(|d| d.attempt_id());
        view.compose(engine).unwrap().0.render();
        let diagnostics = engine.renderer.latest_rdg_diagnostics().unwrap();
        assert!(diagnostics.queue_submitted() && previous != Some(diagnostics.attempt_id()));
        let stats = view.static_gx_stats();
        assert!(stats["last_error"].is_null(), "{stats}");
        if stats["outdoor_claimed_parts"].as_u64() == Some(expected_outdoor as u64) {
            matching_submissions += 1;
            let pixels = engine.renderer.readback_pixels().unwrap();
            assert_eq!(pixels.len(), 96 * 96 * 4);
            if stats["gpu"]["replacement_frames"].as_u64() == Some(before + 1) {
                let items = stats["gpu"]["last_replaced_items"].as_u64().unwrap();
                let runs = stats["gpu"]["last_draw_runs"].as_u64().unwrap();
                assert_eq!(stats["claimed_parts"].as_u64(), Some(items));
                assert!(runs > 0 && items >= runs, "{stats}");
                return (pixels, items, runs);
            }
            assert_eq!(stats["gpu"]["last_fallback"].as_str(), Some("region textures or sampler unavailable"),
                "matching GX source cohort cannot replace ordinary draws: {stats}");
            std::thread::sleep(Duration::from_millis(8));
        } else {
            waiting_for_bake += 1;
            assert!(waiting_for_bake <= menilla_assets::static_gx::IDLE_FRAMES + 1,
                "source cohort for {expected_outdoor} outdoor items did not settle after its quiet window: {stats}");
        }
        assert!(Instant::now() < deadline,
            "GPU replacement for {expected_outdoor} outdoor items timed out after {matching_submissions} matching readbacks: {stats}");
    }
}

fn assert_outdoor_gx_replacement(
    view: &mut WorldView,
    engine: &mut Engine,
    opaque_region_leaves: &std::collections::HashSet<NodeHandle>,
    feather_ray: crate::runtime::source_picking::PickRay,
) {
    use menilla_assets::{model_material::ShadeSelector, static_gx::Shade, surface_material::WowSurfaceMaterial};
    let (baseline, wmo_items, wmo_runs) = outdoor_gx_frame(view, engine, 0);
    let pick = |view: &WorldView, engine: &Engine| {
        view.client_pick_ray(engine, &mut Default::default(), feather_ray, [], |_| None).unwrap()
    };
    let picked = pick(view, engine);
    assert!(picked.world_distance.is_some());
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let eye = scene.active_camera.unwrap();
    let projection = scene.camera(eye).unwrap()
        .unjittered_view_projection_for_world(&scene.world_transform(eye).unwrap()).unwrap();
    let frustum = myth::scene::camera::Frustum::from_matrix(projection);
    let regions = view.rooms.retained_outdoor(scene, &engine.assets, view.origin, &view.lights.bindings(), &frustum);
    let (witness_cell, witness_parts) = regions.iter().find(|(cell, _)| *cell == (4, 61))
        .expect("Northshire boulder cell");
    let mut drawn = std::collections::HashSet::new();
    for (_, parts) in &regions {
        for part in parts.iter().filter(|part| part.state.drawn) {
            let node = part.draw.node;
            assert!(opaque_region_leaves.contains(&node), "claimed a hidden, feathered or non-regional leaf");
            assert!(drawn.insert(node), "two map regions claimed one leaf");
            let material = engine.assets.materials.get(scene.mesh(node).unwrap().material).unwrap();
            let ordinary = material.as_custom::<WowSurfaceMaterial>().unwrap().uniforms();
            let selector = match part.item.shade {
                Shade::Matte => ShadeSelector::Matte,
                Shade::Shaded => ShadeSelector::Shaded,
                Shade::Lit => ShadeSelector::Lit,
                Shade::Rig => panic!("rigid ADT leaf acquired indoor probe shading"),
            };
            assert_eq!(selector.value(), ordinary.sun_scale.x);
            assert_eq!(part.state.shade_byte, ((ordinary.source_tag >> 6) & 255) as u8);
        }
    }
    assert!(drawn.len() > 1, "the fixed Northshire camera must see batchable outdoor leaves");
    let boulder = &view.models[r"world\azeroth\burningsteppes\passivedoodads\rocks\burningsteppesboulders06.mdx"].model;
    let leaf = witness_parts.iter()
        .filter(|part| part.state.drawn && boulder.source_batches().any(|batch| std::ptr::eq(batch, part.item.geometry.as_ref())))
        .map(|part| part.draw.node).min().expect("visible boulder that lost its depth draw after a material write");
    let material = engine.assets.materials.get(scene.mesh(leaf).unwrap().material).unwrap();
    let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
    let original = surface.highlight();
    for (highlight, expected) in [(Vec3::splat(0.25).extend(0.), false), (original, true)] {
        surface.set_highlight(highlight);
        let updated = view.rooms.retained_outdoor(scene, &engine.assets, view.origin, &view.lights.bindings(), &frustum);
        let (_, parts) = updated.iter().find(|(cell, _)| cell == witness_cell).unwrap();
        assert!(Arc::ptr_eq(witness_parts.shared(), parts.shared()));
        assert_eq!(parts.iter().find(|part| part.draw.node == leaf).unwrap().state.drawn, expected,
            "ordinary highlight must revoke and restore this leaf's GX draw");
    }
    view.static_world.set_outdoor_enabled(true);
    let (mixed, items, runs) = outdoor_gx_frame(view, engine, drawn.len());
    assert_eq!(items, wmo_items + drawn.len() as u64);
    assert!(runs < wmo_runs + drawn.len() as u64, "outdoor GX emitted no fewer runs than the source leaves");
    assert_eq!(changed(&baseline, &mixed), 0, "fixed-clock WMO-only and WMO+outdoor pixels differ");
    assert_eq!(pick(view, engine), picked, "feather-band public pick changed after GPU replacement");

    // Mask only the exact M2 leaves that reached the cohort. Their normal
    // pick, fade and shade owners stay alive for both render routes.
    let scene = engine.scene_manager.get_scene_mut(view.scene_handle).unwrap();
    for &node in &drawn {
        scene.edit_node(node).set_visible(false);
    }
    let (hidden, hidden_items, hidden_runs) = outdoor_gx_frame(view, engine, 0);
    assert_eq!((hidden_items, hidden_runs), (wmo_items, wmo_runs));
    let scene = engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let hidden_regions = view.rooms.retained_outdoor(scene, &engine.assets, view.origin, &view.lights.bindings(), &frustum);
    let (_, hidden_parts) = hidden_regions.iter().find(|(cell, _)| cell == witness_cell).unwrap();
    assert!(Arc::ptr_eq(witness_parts.shared(), hidden_parts.shared()), "visibility rebuilt resident cell geometry");
    view.static_world.set_outdoor_enabled(false);
    let (hidden_control, _, _) = outdoor_gx_frame(view, engine, 0);
    assert_eq!(changed(&hidden, &hidden_control), 0, "retained M2 leaked past a hidden source leaf");
    let contribution = changed(&baseline, &hidden_control);
    assert!(contribution > 0, "claimed M2 leaves must contribute visible pixels");
    assert_eq!((view.seconds, view.scene_clock.get()), (CLOCK, CLOCK));
    eprintln!("outdoor GX WMO-only {wmo_items} items/{wmo_runs} runs, mixed {items} items/{runs} runs, {contribution} contributed pixels");
}

/// Exercise the real source factory/room/pick owners, rather than hand-building
/// an already-baked cell. Test-only masking isolates these actual cells' pixels;
/// unrelated ordinary meshes retain their owners and are restored afterward.
#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a native GPU; source native cells, whole-model pixels, queries and fallback"]
fn installed_native_static_cells_preserve_source_owners_queries_and_policy_fallback() {
    use crate::runtime::source_picking::{Candidate,NativePickSources,PickKind,PickKey,PickRay,
        PickState,PublishedStaticModel,SourceCandidate};
    use menilla_assets::{DecodedModel,static_gx::NativeStaticCellMaterial,surface_material::WowSurfaceMaterial};
    use myth::resources::{RenderableMaterialTrait,ToneMappingMode};
    struct Env(std::ffi::OsString);
    impl Drop for Env { fn drop(&mut self) {
        if self.0.is_empty() {std::env::remove_var("WOW_NATIVE_STATIC_CELLS");}
        else {std::env::set_var("WOW_NATIVE_STATIC_CELLS",&self.0);}
    }}
    // Installed tests run serially (--test-threads=1). This guard also restores
    // the caller's opt-in when a source assertion unwinds.
    let _environment=Env(std::env::var_os("WOW_NATIVE_STATIC_CELLS").unwrap_or_default());
    std::env::set_var("WOW_NATIVE_STATIC_CELLS","1");
    let mut engine=Engine::default();
    pollster::block_on(engine.init_headless(128,128,None)).unwrap();
    let mut view=WorldView::load_client_at(&mut engine,options(),CLOCK).unwrap();
    view.static_world.set_enabled(false);
    settle_view(&mut view,&mut engine);
    let source_snapshot=|view:&WorldView|view.placements.iter().filter(|((wmo,_),_)|!*wmo)
        .map(|(&identity,p)|(identity,(p.holders,p.model_keys.clone(),
            p.source_transform.translation.map(f32::to_bits),
            p.source_transform.rotation.map(f32::to_bits),p.source_transform.scale.map(f32::to_bits))))
        .collect::<BTreeMap<_,_>>();
    let initial_source=source_snapshot(&view);
    assert!(!initial_source.is_empty(),"fixture needs actual authoritative MDDFs");
    let logical=|view:&WorldView,engine:&Engine| {
        let scene=engine.scene_manager.get_scene(view.scene_handle).unwrap();
        let mut out=Vec::new();
        for (&(wmo,id),placement) in &view.placements {
            if wmo {continue}
            let model=&view.models[&placement.model_keys[0]].model;
            if let Some(parts)=view.rooms.pick_parts(placement.root,model) {
                for &(batch,node) in parts.batches().collect::<Vec<_>>().iter() {
                    if scene.mesh(node).is_none() {out.push((id,placement.root,model.clone(),batch,node));}
                }
            }
        }
        out
    };
    let before=view.rooms.stats();
    let logical_before=logical(&view,&engine);
    let owners=before["native_cell_owners"].as_u64().unwrap();
    let cross_root_owners=view.rooms.native_cell_cross_root_owners();
    assert!(cross_root_owners>0,"actual source cells must merge distinct authoritative MDDF roots, not only batches of one model: {before}");
    let logical_count=before["native_cell_logical_parts"].as_u64().unwrap();
    assert!(owners>0 && logical_count>owners,
        "real source batching must reduce Mesh count, not merely toggle a path: {before}");
    assert_eq!(logical_before.len() as u64,logical_count);
    for (_,root,model,_,node) in &logical_before {
        assert!(model.source_static_cell_eligible());
        assert!(engine.scene_manager.get_scene(view.scene_handle).unwrap().mesh(*node).is_none());
        assert!(view.placements.values().any(|placement|placement.root==*root));
    }
    let anchor=menilla_assets::wow_to_myth(view.options.anchor_wow);
    let source_visible=logical_before.iter().filter(|entry|view.rooms.native_cell_root_source_visible(
        engine.scene_manager.get_scene(view.scene_handle).unwrap(),entry.1)).collect::<Vec<_>>();
    let candidates=if source_visible.is_empty() {logical_before.iter().collect::<Vec<_>>()} else {source_visible.clone()};
    let (_,root,model,batch,node)=candidates.into_iter().min_by(|a,b| {
        let source=|root|view.placements.values().find(|p|p.root==root).unwrap().source_transform.translation;
        Vec3::from(source(a.1)).distance_squared(anchor).total_cmp(&Vec3::from(source(b.1)).distance_squared(anchor))
    }).unwrap().clone();
    let world=crate::runtime::source_visibility::live_world(engine.scene_manager.get_scene(view.scene_handle).unwrap(),root).unwrap();
    let mut low=Vec3::splat(f32::INFINITY);let mut high=Vec3::splat(f32::NEG_INFINITY);
    for geometry in model.source_batches() {for &position in &geometry.positions {
        let p=world.transform_point3(menilla_assets::wow_to_myth(position));low=low.min(p);high=high.max(p);
    }}
    let center=(low+high)*0.5;let radius=(high-low).length().max(1.);
    eprintln!("NATIVE_CELL_VISIBILITY_SELECTED {}",serde_json::json!({
        "path":model.path,"batch":batch,"initial_owners":owners,"cross_root_owners":cross_root_owners,
        "logical_candidates":logical_before.len(),"source_visible_candidates":source_visible.len(),
        "world_bounds":[low.to_array(),high.to_array()],"center":center.to_array(),"radius":radius,
        "witness":view.rooms.native_cell_pixel_witness(engine.scene_manager.get_scene(view.scene_handle).unwrap(),root)}));
    let eye=center+Vec3::new(0.,radius*0.35,radius*1.8);
    let camera=Quat::from_mat4(&Mat4::look_at_rh(eye,center,Vec3::Y).inverse());
    view.set_client_camera(&mut engine,menilla_assets::myth_to_wow(eye+view.origin),camera).unwrap();
    let deadline=Instant::now()+Duration::from_secs(180);
    loop {
        view.update(&mut engine,0.).unwrap();engine.update(0.);
        if view.atmosphere.as_ref().unwrap().pending_horizon_tiles(eye,view.origin)==0 {break}
        assert!(Instant::now()<deadline,"actual source camera horizon did not settle");
    }
    view.prepare_render(&mut engine).unwrap();
    // Camera/horizon settling may legitimately change the resident tile set.
    // Representation assertions below compare the now-settled same residency.
    let settled_source=source_snapshot(&view);
    let mesh=model.source_batch_shared(batch).unwrap();
    let leaf_world=crate::runtime::source_visibility::live_world(engine.scene_manager.get_scene(view.scene_handle).unwrap(),node).unwrap();
    let (point,normal)=mesh.indices.chunks_exact(3).find_map(|tri| {
        let a=leaf_world.transform_point3(menilla_assets::wow_to_myth(mesh.positions[tri[0] as usize]));
        let b=leaf_world.transform_point3(menilla_assets::wow_to_myth(mesh.positions[tri[1] as usize]));
        let c=leaf_world.transform_point3(menilla_assets::wow_to_myth(mesh.positions[tri[2] as usize]));
        let n=(b-a).cross(c-a).normalize_or_zero();(n.length_squared()>0.5).then_some(((a+b+c)/3.,n))
    }).expect("real source triangles");
    let ray=PickRay {origin:point+normal*2.,direction:-normal};
    let tangent=normal.any_orthonormal_vector();let up=normal.cross(tangent);
    let behind=point-normal*3.;
    let unknown=Arc::new(DecodedModel::static_mesh("unknown-mounted-cell-occlusion",
        vec![(behind-tangent-up).to_array(),(behind+tangent-up).to_array(),(behind+up).to_array()],
        vec![normal.to_array();3],vec![[0.,0.];3],vec![0,1,2],vec![255;4],[1,1]).unwrap());
    let unknown_model=menilla_assets::publish_decoded_model(&engine.assets,&unknown,None).unwrap();
    let (unknown_root,_)=unknown_model.instantiate_for_runtime(engine.scene_manager.get_scene_mut(view.scene_handle).unwrap(),&engine.assets).unwrap();
    let empty_world=crate::runtime::camera::collision::CollisionWorld::new(vec![],vec![],vec![]).unwrap();
    let query_picker=PickState::default();
    let query=|view:&WorldView,engine:&Engine,mounted:bool| {
        let scene=engine.scene_manager.get_scene(view.scene_handle).unwrap();
        let picker=&query_picker;
        let candidates=||[SourceCandidate {geometry:Candidate {key:PickKey::Object(0x26),kind:PickKind::Object {interactive:true},root:unknown_root,model:&unknown},mounted,selectable:true}];
        let parts=|_:&Candidate<'_>|None;
        let published=||vec![PublishedStaticModel {root,model:&model}];
        let published_parts=|root,model:&menilla_assets::PublishedModel|view.rooms.logical_pick_parts(root,model);
        let full=picker.pick_source_with_native(scene,ray,&empty_world,candidates(),|_|None,
            NativePickSources {parts:&parts,published:&published,indexed_published:None,published_parts:Some(&published_parts),rooms: &view.rooms});
        let diagnostics=picker.envelope_diagnostics();
        let hover=picker.pick_targets_with_native(scene,ray,&empty_world,candidates(),|_|None,
            NativePickSources {parts:&parts,published:&published,indexed_published:None,published_parts:Some(&published_parts),rooms: &view.rooms});
        (full,hover,diagnostics)
    };
    for mounted in [false,true] {
        let (full,hover,diagnostics)=query(&view,&engine,mounted);
        assert!(full.world_distance.is_some_and(|distance|distance<=2.01),"actual logical MDDF must occlude full/press queries");
        assert!(full.nearest.is_none() && hover.nearest.is_none(),"unknown/mounted target behind source geometry remains occluded");
        assert_eq!((diagnostics.native_owned_queries,diagnostics.native_owned_fallback),(0,1));
    }
    let mut public_picker=crate::presentation::actors::ClientPicking::default();
    let public_before=view.client_pick_ray(&engine,&mut public_picker,ray,[],|_|None).unwrap();
    assert!(public_before.world_distance.is_some(),"the public full query must retain its world-distance lane");
    engine.scene_manager.get_scene_mut(view.scene_handle).unwrap().edit_node(unknown_root).set_visible(false);
    // Keep source/room/collision owners intact. Only unrelated ordinary GPU
    // meshes are masked, so actual qualified whole-model contributions cannot
    // hide behind terrain or a WMO in this material/depth parity control.
    let ordinary_masks={
        let scene=engine.scene_manager.get_scene(view.scene_handle).unwrap();
        scene.nodes.iter().filter_map(|(node,_)| {
            let mesh=scene.mesh(node)?;let material=engine.assets.materials.get(mesh.material)?;
            material.as_custom::<NativeStaticCellMaterial>().is_none().then_some((node,mesh.visible))
        }).collect::<Vec<_>>()
    };
    {
        let scene=engine.scene_manager.get_scene_mut(view.scene_handle).unwrap();
        for &(node,_) in &ordinary_masks {scene.mesh_mut(node).unwrap().visible=false;}
        scene.tone_mapping.set_mode(ToneMappingMode::Linear);scene.tone_mapping.set_exposure(1.);
        scene.tone_mapping.set_gamma(1.);scene.tone_mapping.set_film_grain(0.);
        scene.tone_mapping.set_chromatic_aberration(0.);scene.tone_mapping.set_vignette_intensity(0.);
        scene.bloom.set_enabled(false);scene.ssao.set_enabled(false);scene.ssgi.set_enabled(false);
        scene.ssr.set_enabled(false);scene.ssss.set_enabled(false);
        if let Some(camera)=scene.active_camera {scene.camera_mut(camera).unwrap().aa_mode=AntiAliasingMode::None;}
    }
    let pixel_facts=|pixels:&[u8]| {
        let unique=pixels.chunks_exact(4).map(|pixel|<[u8;4]>::try_from(pixel).unwrap()).collect::<BTreeSet<_>>();
        serde_json::json!({"pixels":pixels.len()/4,"nonblack":pixels.chunks_exact(4).filter(|pixel|pixel[..3].iter().any(|byte|*byte!=0)).count(),
            "unique_rgba":unique.len(),"first_rgba":pixels.get(..4)})
    };
    let before_pixels=render(&mut view,&mut engine);
    eprintln!("NATIVE_CELL_VISIBILITY_BEFORE {}",serde_json::json!({
        "camera_eye_local":eye.to_array(),"camera_target_local":center.to_array(),"camera_rotation":camera.to_array(),
        "actual_camera":engine.scene_manager.get_scene(view.scene_handle).unwrap().main_camera_bundle().map(|(transform,camera)|
            serde_json::json!({"position":transform.position.to_array(),"rotation":transform.rotation.to_array(),"fov":camera.fov(),"aspect":camera.aspect(),"near":camera.near()})),
        "pixels":pixel_facts(&before_pixels),"witness":view.rooms.native_cell_pixel_witness(engine.scene_manager.get_scene(view.scene_handle).unwrap(),root)}));
    engine.scene_manager.get_scene_mut(view.scene_handle).unwrap().edit_node(root).set_visible(false);
    view.update(&mut engine,0.).unwrap();
    let hidden=render(&mut view,&mut engine);
    let contribution=changed(&before_pixels,&hidden);
    eprintln!("NATIVE_CELL_VISIBILITY_HIDDEN {}",serde_json::json!({
        "changed_pixels":contribution,"required_changed_pixels_gt":4,"pixels":pixel_facts(&hidden),
        "witness":view.rooms.native_cell_pixel_witness(engine.scene_manager.get_scene(view.scene_handle).unwrap(),root)}));
    assert!(contribution>4,"the actual source cell model must contribute GPU pixels, not only CPU membership");
    engine.scene_manager.get_scene_mut(view.scene_handle).unwrap().edit_node(root).set_visible(true);
    view.update(&mut engine,0.).unwrap();
    let recovered=render(&mut view,&mut engine);
    assert_eq!(before_pixels,recovered,"whole-model source root visibility recovers without rebake");
    let templates=model.native_cell_mesh_templates(&engine.assets).unwrap();
    let material=templates.iter().find(|(index,_)|*index==batch).unwrap().1.material;
    let (published,v,id)=engine.assets.materials.get_entry_with_identity(material).unwrap();
    let surface=published.as_custom::<WowSurfaceMaterial>().unwrap();
    let uniform_before={let u=surface.uniforms();bytemuck::bytes_of(&*u).to_vec()};
    let version_before=surface.version();
    let old=surface.settings().blend_state;
    assert!(old.is_none() || old==Some(wgpu::BlendState::REPLACE));
    // Same physical equation, genuinely different policy/version under the same
    // asset handle: this must invalidate a cell even though UBO bytes match.
    surface.settings_mut().blend_state=if old.is_none() {Some(wgpu::BlendState::REPLACE)} else {None};
    assert_ne!(surface.version(),version_before);
    assert_eq!({let u=surface.uniforms();bytemuck::bytes_of(&*u).to_vec()},uniform_before);
    let (_,after_v,after_id)=engine.assets.materials.get_entry_with_identity(material).unwrap();
    assert_eq!((v,id),(after_v,after_id),"same-handle policy edits do not replace the asset generation");
    view.prepare_native_cell_queries(&mut engine).unwrap();
    assert!(engine.scene_manager.get_scene(view.scene_handle).unwrap().mesh(node).is_some(),
        "same-handle policy edit must restore ordinary source meshes before queries");
    let ordinary=render(&mut view,&mut engine);
    let max_error=recovered.iter().zip(&ordinary).map(|(&a,&b)|a.abs_diff(b)).max().unwrap();
    assert!(max_error<=1,"whole actual model cell/ordinary native pixels differ: {max_error}");
    assert!(engine.renderer.latest_rdg_diagnostics().is_some_and(|d|d.queue_submitted()));
    {
        let scene=engine.scene_manager.get_scene_mut(view.scene_handle).unwrap();
        for &(node,visible) in &ordinary_masks {if let Some(mesh)=scene.mesh_mut(node) {mesh.visible=visible;}}
        scene.edit_node(unknown_root).set_visible(true);
    }
    let public_after=view.client_pick_ray(&engine,&mut public_picker,ray,[],|_|None).unwrap();
    assert_eq!(public_after,public_before,"the public full query keeps identical current geometry after material fallback");
    for mounted in [false,true] {
        let (full,hover,_)=query(&view,&engine,mounted);
        let scene=engine.scene_manager.get_scene(view.scene_handle).unwrap();
        let legacy=PickState::default().pick_source(scene,ray,&empty_world,
            [SourceCandidate {geometry:Candidate {key:PickKey::Object(0x26),kind:PickKind::Object {interactive:true},root:unknown_root,model:&unknown},mounted,selectable:true}],[],[PublishedStaticModel {root,model:&model}]);
        assert_eq!(full,legacy,"fallback uses the exact current ordinary static query oracle");
        assert_eq!(hover.nearest,legacy.nearest);
    }
    let remaining=logical(&view,&engine);
    let pair=remaining.iter().enumerate().find_map(|(index,a)|remaining.iter().skip(index+1)
        .find(|b|a.1!=b.1 && a.3==b.3 && a.2.same_publication(&b.2)).map(|b|(a.clone(),b.clone())))
        .or_else(||remaining.iter().enumerate().find_map(|(index,a)|remaining.iter().skip(index+1)
            .find(|b|a.1!=b.1).map(|b|(a.clone(),b.clone()))))
        .expect("the installed fixture must retain two independent actual MDDFs for a registered-owner reparent");
    let ((a_id,a_root,a_model,a_batch,a_node),(b_id,b_root,b_model,_,_))=pair;
    let same_source=a_model.same_publication(&b_model);
    engine.scene_manager.get_scene_mut(view.scene_handle).unwrap().attach(a_node,b_root);
    view.prepare_native_cell_queries(&mut engine).unwrap();
    assert_eq!(view.rooms.stats()["native_cell_owners"],0,"losing a closed registered source scope conservatively restores all native cells");
    assert!(engine.scene_manager.get_scene(view.scene_handle).unwrap().mesh(a_node).is_some(),"a reparented logical source leaf must be materialized before legacy traversal");
    let scene=engine.scene_manager.get_scene(view.scene_handle).unwrap();
    let parts=view.rooms.pick_parts(a_root,&a_model).unwrap();
    assert!(!parts.within_root(scene,a_root,|root|view.rooms.is_model_root(root)),"reparented parts cannot borrow old ownership");
    let source=a_model.source_batch_shared(a_batch).unwrap();
    let current=crate::runtime::source_visibility::live_world(scene,a_node).unwrap();
    let (hit,normal)=source.indices.chunks_exact(3).find_map(|tri| {
        let a=current.transform_point3(menilla_assets::wow_to_myth(source.positions[tri[0] as usize]));
        let b=current.transform_point3(menilla_assets::wow_to_myth(source.positions[tri[1] as usize]));
        let c=current.transform_point3(menilla_assets::wow_to_myth(source.positions[tri[2] as usize]));
        let n=(b-a).cross(c-a).normalize_or_zero();(n.length_squared()>0.5).then_some(((a+b+c)/3.,n))
    }).unwrap();
    let reparent_ray=PickRay {origin:hit+normal*2.,direction:-normal};
    let tangent=normal.any_orthonormal_vector();let up=normal.cross(tangent);let behind=hit-normal*3.;
    let moved_unknown=Arc::new(DecodedModel::static_mesh("registered-owner-reparent-unknown",
        vec![(behind-tangent-up).to_array(),(behind+tangent-up).to_array(),(behind+up).to_array()],
        vec![normal.to_array();3],vec![[0.,0.];3],vec![0,1,2],vec![255;4],[1,1]).unwrap());
    let moved_model=menilla_assets::publish_decoded_model(&engine.assets,&moved_unknown,None).unwrap();
    let (moved_root,_)=moved_model.instantiate_for_runtime(engine.scene_manager.get_scene_mut(view.scene_handle).unwrap(),&engine.assets).unwrap();
    let picker=PickState::default();
    for mounted in [false,true] {
        let scene=engine.scene_manager.get_scene(view.scene_handle).unwrap();
        let candidate=||[SourceCandidate {geometry:Candidate {key:PickKey::Object(0x27),kind:PickKind::Object {interactive:true},root:moved_root,model:&moved_unknown},mounted,selectable:true}];
        let parts=|_:&Candidate<'_>|None;
        let published=||vec![PublishedStaticModel {root:a_root,model:&a_model},PublishedStaticModel {root:b_root,model:&b_model}];
        let published_parts=|root,model:&menilla_assets::PublishedModel|view.rooms.logical_pick_parts(root,model);
        let full=picker.pick_source_with_native(scene,reparent_ray,&empty_world,candidate(),|_|None,
            NativePickSources {parts:&parts,published:&published,indexed_published:None,published_parts:Some(&published_parts),rooms: &view.rooms});
        let hover=picker.pick_targets_with_native(scene,reparent_ray,&empty_world,candidate(),|_|None,
            NativePickSources {parts:&parts,published:&published,indexed_published:None,published_parts:Some(&published_parts),rooms: &view.rooms});
        let fresh=PickState::default().pick_source(scene,reparent_ray,&empty_world,candidate(),[],published());
        assert_eq!(full,fresh,"A to registered B must use fresh original full/press traversal");
        assert_eq!((hover.unit,hover.object,hover.nearest),(fresh.unit,fresh.object,fresh.nearest),"hover must use the same current generic ownership boundaries");
    }
    assert_eq!(source_snapshot(&view),settled_source,"UID, source SRT and duplicate-holder ownership are unchanged by renderer representation within the settled residency");
    {
        let scene=engine.scene_manager.get_scene_mut(view.scene_handle).unwrap();
        for &(node,visible) in &ordinary_masks {if let Some(mesh)=scene.mesh_mut(node) {mesh.visible=visible;}}
    }
    let after=view.rooms.stats();
    eprintln!("NATIVE_CELL_WORLD_GPU {}",serde_json::json!({"initial":before,"after":after,
        "native_cell_cross_root_owners":cross_root_owners,"actual_mddf_roots":settled_source.len(),"initial_loaded_mddf_roots":initial_source.len(),"duplicate_holder_roots":settled_source.values().filter(|p|p.0>1).count(),
        "selected_path":model.path,"selected_batch":batch,"model_hidden_changed_pixels":contribution,
        "whole_model_rgba_max_error":max_error,"whole_model_rgba_max_error_limit":1,
        "gpu_scope":"actual WorldView qualified cells; unrelated ordinary meshes masked only for this pixel control",
        "full_query_and_unknown_mounted_fallback":true,"same_handle_policy_fallback":true,
        "source_srt_uid_holders_unchanged":true,"reparent_fallback":true,"late_gx_disabled":true,
        "reparent_mddf_ids":[a_id,b_id],"reparent_same_publication":same_source}));
    let scene_handle=view.scene_handle;
    view.unload(&mut engine);
    assert!(engine.scene_manager.get_scene(scene_handle).is_none());
}
