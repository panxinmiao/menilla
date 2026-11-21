//! Canonical CPU model payload. Geometry is in Myth axes; authored curves remain raw.
use anyhow::{ensure, Context, Result};
use benilla_formats::{
    BlpMipChain, Chain, GlobalSeqBone, ModelAnimation, ModelBlend, RenderSubmesh, Skeleton,
};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DecodedTexture {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 levels in source order. Never encoded as PNG/glTF.
    pub mips: Vec<Vec<u8>>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DecodedBone {
    pub name: String,
    pub parent: Option<usize>,
    pub translation: Vec3,
    pub inverse_bind: Mat4,
    /// Camera-facing palette arms, applied after source animation sampling.
    pub billboard: Option<benilla_formats::BillboardKind>,
    /// Authored parent-frame replacement, applied by the live affine palette.
    /// This can be present even when the skeleton has no billboard bones.
    pub parent_arm: Option<benilla_formats::ParentArm>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DecodedBoneTrack {
    pub translations: Vec<Vec3>,
    pub rotations: Vec<Quat>,
    pub scales: Vec<Vec3>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DecodedClip {
    pub name: String,
    pub times: Vec<f32>,
    pub bones: Vec<DecodedBoneTrack>,
    /// Original sequence keys, including bone/payload metadata. Event indices
    /// remain stable when publishing the generic Myth animation timeline.
    pub events: Vec<benilla_formats::AnimEvent>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DecodedModel {
    /// Positions/normals already in Myth coordinates; original render state retained.
    pub meshes: Vec<RenderSubmesh>,
    pub textures: HashMap<String, DecodedTexture>,
    pub bones: Vec<DecodedBone>,
    pub clips: Vec<DecodedClip>,
    /// Raw source curves stay typed and shared; metadata contains only model facts.
    pub source_rig: Option<Arc<PreparedRig>>,
    pub source_info: Option<Arc<crate::ModelSourceInfo>>,
    #[serde(with = "crate::wire::json")]
    pub metadata: Value,
}
impl DecodedModel {
    /// Construct terrain already expressed in Myth coordinates.
    pub fn static_mesh(
        name: &str,
        positions: Vec<[f32; 3]>,
        normals: Vec<[f32; 3]>,
        uvs: Vec<[f32; 2]>,
        indices: Vec<u32>,
        rgba: Vec<u8>,
        size: [u32; 2],
    ) -> Result<Self> {
        ensure!(
            size[0] > 0 && size[1] > 0 && rgba.len() == (size[0] as usize) * (size[1] as usize) * 4,
            "invalid terrain texture"
        );
        ensure!(
            !positions.is_empty()
                && normals.len() == positions.len()
                && uvs.len() == positions.len(),
            "invalid terrain vertex streams"
        );
        ensure!(
            positions.iter().flatten().all(|x| x.is_finite())
                && indices.iter().all(|&i| (i as usize) < positions.len()),
            "invalid terrain geometry"
        );
        let mut mesh = empty_mesh();
        mesh.positions = positions;
        mesh.normals = normals;
        mesh.uvs = uvs;
        mesh.indices = indices;
        mesh.texture = Some(name.into());
        mesh.wrap_x = false;
        mesh.wrap_y = false;
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for p in &mesh.positions {
            for k in 0..3 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
        let metadata = json!({"identity":name,"asset_format":"myth-native-v1","bounds":{"min":min,"max":max},"clips":{},"validation":{"vertices":mesh.positions.len(),"triangles":mesh.indices.len()/3,"primitives":1,"bones":0,"finite_geometry":true,"indices_in_range":true}});
        Ok(Self {
            meshes: vec![mesh],
            textures: HashMap::from([(
                name.into(),
                DecodedTexture {
                    width: size[0],
                    height: size[1],
                    mips: vec![rgba],
                },
            )]),
            bones: vec![],
            clips: vec![],
            source_rig: None,
            source_info: None,
            metadata,
        })
    }
}
fn empty_mesh() -> RenderSubmesh {
    RenderSubmesh {
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        uvs2: vec![],
        indices: vec![],
        texture: None,
        skin_slot: None,
        geoset_id: 0,
        char_slot: None,
        blend: ModelBlend::Opaque,
        wrap_x: true,
        wrap_y: true,
        two_sided: false,
        joints: vec![],
        weights: vec![],
        vertex_colors: vec![],
        interior: false,
        emissive: false,
        icon_slot: false,
        sidn: None,
        window: false,
        additive: false,
        no_depth_write: false,
        no_depth_test: false,
        no_hit_test: false,
        fog_policy: Default::default(),
        billboard: None,
        welded_billboard: false,
        alpha_anim: None,
        uv_anim: None,
        uv_seq: None,
        uv_rot_seq: None,
        uv_scale_seq: None,
        rgb_anim: None,
        rgb_seq: None,
        wmo_batch: None,
        wmo_group: None,
        section: None,
        env_map: false,
        stage1: None,
        combine: 0,
        order: None,
    }
}

#[derive(Clone, Debug)]
pub struct NativeAppearance {
    pub key: String,
    pub model: Value,
    pub decoded: std::sync::Arc<DecodedModel>,
}

/// The source sequence directory and its host-facing names, without a sampling rate.
pub struct ModelRig<'a> {
    pub skeleton: &'a Skeleton,
    pub globals: &'a [GlobalSeqBone],
    pub animations: Vec<(String, &'a ModelAnimation)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PreparedRig {
    pub skeleton: Skeleton,
    pub globals: Vec<GlobalSeqBone>,
    pub animations: Arc<Vec<Arc<ModelAnimation>>>,
    pub names: BTreeMap<usize, String>,
}

/// Attach an explicitly authored source rig to an already prepared CPU model.
/// This stores raw curves; it never infers a rig from compatibility samples.
pub fn set_model_source_rig(model: &mut DecodedModel, rig: ModelRig<'_>) -> Result<()> {
    let mut names = BTreeMap::new();
    let mut animations = Vec::new();
    let mut checks = Vec::new();
    for (name, animation) in rig.animations {
        if names.contains_key(&animation.seq_index) {
            continue;
        }
        names.insert(animation.seq_index, name.clone());
        checks.push(json!({
            "name":name, "animation_id":animation.anim_id,
            "sequence_index":animation.seq_index, "move_speed":animation.move_speed,
            "blend_time":animation.blend_time, "looping":animation.looping,
            "duration":animation.duration, "event_count":animation.events.len(),
        }));
        animations.push(animation.clone());
    }
    model.source_rig = Some(Arc::new(PreparedRig {
        skeleton: rig.skeleton.clone(),
        globals: rig.globals.to_vec(),
        animations: Arc::new(animations.into_iter().map(Arc::new).collect()),
        names,
    }));
    model.metadata["menilla_pose_rig"] = json!(!model.bones.is_empty());
    model.metadata["validation"]["animations"] = json!(checks);
    Ok(())
}

pub fn decoded_model_lights(
    bytes: &[u8],
    skeleton: &Skeleton,
) -> Vec<crate::source_world_lights::DecodedModelLight> {
    benilla_formats::parse_m2_lights(bytes)
        .into_iter()
        .map(|def| crate::source_world_lights::DecodedModelLight {
            bone_pivot: skeleton
                .bones
                .get(def.bone as usize)
                .map_or([0.; 3], |bone| bone.pivot),
            def,
        })
        .collect()
}
pub fn model_lighting_metadata(bytes: &[u8], skeleton: &Skeleton) -> Value {
    json!({"source_model_lighting_version":1,"source_model_lighting_status":"ready","source_model_lighting_space":"wow_model_local","source_model_lights":decoded_model_lights(bytes,skeleton),"source_model_has_lit_emitters":benilla_formats::parse_m2_particle_emitters(bytes).ok().map(|v|v.iter().any(|e|e.lit && (e.texture.is_some() || e.geometry_model.is_some()) && e.params.peak_lifespan()>0. && e.timing.peak_rate()>0.)),"source_model_bounds":benilla_formats::parse_m2_bounds(bytes).ok()})
}

/// Decode textures and preserve raw animation channels for the single Myth publisher.
/// Clip metadata contains duration and events; production poses use the raw channels.
pub fn decode_model_meshes(
    chain: &Chain,
    source: &[RenderSubmesh],
    rig: Option<ModelRig<'_>>,
    overrides: &HashMap<String, BlpMipChain>,
) -> Result<DecodedModel> {
    decode_model_meshes_for_usage(chain, source, rig, overrides, true, false)
}

/// Expand compatibility tracks at authored key times for explicit diagnostics.
/// This extra sampling is not needed by the Myth publisher or loader Workers.
pub fn decode_model_meshes_with_diagnostic_tracks(
    chain: &Chain,
    source: &[RenderSubmesh],
    rig: Option<ModelRig<'_>>,
    overrides: &HashMap<String, BlpMipChain>,
) -> Result<DecodedModel> {
    decode_model_meshes_for_usage(chain, source, rig, overrides, true, true)
}

pub(crate) fn decode_model_meshes_for_usage(
    chain: &Chain,
    source: &[RenderSubmesh],
    rig: Option<ModelRig<'_>>,
    overrides: &HashMap<String, BlpMipChain>,
    live_pose: bool,
    diagnostic_tracks: bool,
) -> Result<DecodedModel> {
    let mut meshes = source.to_vec();
    let mut textures = HashMap::new();
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for mesh in &mut meshes {
        ensure!(
            mesh.positions.len() == mesh.uvs.len()
                && mesh
                    .indices
                    .iter()
                    .all(|i| (*i as usize) < mesh.positions.len()),
            "invalid source model geometry"
        );
        for point in &mut mesh.positions {
            let value = crate::wow_to_myth(*point);
            ensure!(value.is_finite(), "nonfinite source model vertex");
            lo = lo.min(value);
            hi = hi.max(value);
            *point = value.to_array();
        }
        for normal in &mut mesh.normals {
            *normal = crate::wow_to_myth(*normal).to_array();
        }
        if rig.is_none() || !live_pose {
            mesh.joints.clear();
            mesh.weights.clear();
        }
        for name in mesh.texture.iter().chain(
            mesh.stage1
                .iter()
                .filter_map(|stage| stage.texture.as_ref()),
        ) {
            if textures.contains_key(name) {
                continue;
            }
            let texture = match overrides.get(name) {
                Some(value) => value.clone(),
                None => benilla_formats::blp_bytes_to_mip_chain(
                    &chain
                        .read(name)
                        .with_context(|| format!("decoding source texture {name}"))?,
                )?,
            }
            .into_rgba8();
            textures.insert(
                name.clone(),
                DecodedTexture {
                    width: texture.width,
                    height: texture.height,
                    mips: texture.mips,
                },
            );
        }
    }
    if !lo.is_finite() {
        lo = Vec3::ZERO;
        hi = Vec3::ZERO;
    }
    let mut bones = Vec::new();
    let mut clips = Vec::new();
    let mut aliases = serde_json::Map::new();
    let mut checks = Vec::new();
    let mut prepared = None;
    if let Some(rig) = rig {
        if live_pose {
            for (index, bone) in rig.skeleton.bones.iter().enumerate() {
                let parent = usize::try_from(bone.parent).ok();
                ensure!(
                    parent.is_none_or(|p| p < rig.skeleton.bones.len() && p != index),
                    "invalid source bone parent"
                );
                let pivot = crate::wow_to_myth(bone.pivot);
                let offset = pivot
                    - parent.map_or(Vec3::ZERO, |p| {
                        crate::wow_to_myth(rig.skeleton.bones[p].pivot)
                    });
                bones.push(DecodedBone {
                    name: format!("m2_bone_{index}"),
                    parent,
                    translation: offset,
                    inverse_bind: Mat4::from_translation(-pivot),
                    billboard: bone.billboard,
                    parent_arm: bone.parent_arm,
                });
            }
        }
        let mut unique = BTreeMap::new();
        let mut animations = Vec::new();
        let basis = Quat::from_mat3(&glam::Mat3::from_cols(-Vec3::Z, -Vec3::X, Vec3::Y));
        for (name, animation) in rig.animations {
            if let Some(canonical) = unique.get(&animation.seq_index) {
                aliases.insert(name, json!(canonical));
                continue;
            }
            unique.insert(animation.seq_index, name.clone());
            aliases.insert(name.clone(), json!(name));
            let mut times = vec![0., animation.duration];
            for key in animation
                .bones
                .iter()
                .filter(|_| live_pose && diagnostic_tracks)
            {
                times.extend(key.translation.iter().map(|k| k.0));
                times.extend(key.rotation.iter().map(|k| k.0));
                times.extend(key.scale.iter().map(|k| k.0));
            }
            times.retain(|t| t.is_finite() && *t >= 0. && *t <= animation.duration);
            times.sort_by(f32::total_cmp);
            times.dedup();
            let tracks = bones
                .iter()
                .filter(|_| diagnostic_tracks)
                .enumerate()
                .map(|(index, bone)| {
                    let keys = animation
                        .bones
                        .iter()
                        .find(|keys| usize::from(keys.bone) == index);
                    DecodedBoneTrack {
                        translations: times
                            .iter()
                            .map(|t| {
                                bone.translation
                                    + keys.map_or(Vec3::ZERO, |k| {
                                        crate::wow_to_myth(sample_vec(&k.translation, *t, [0.; 3]))
                                    })
                            })
                            .collect(),
                        rotations: times
                            .iter()
                            .map(|t| {
                                keys.map_or(Quat::IDENTITY, |k| {
                                    basis * sample_quat(&k.rotation, *t) * basis.inverse()
                                })
                            })
                            .collect(),
                        scales: times
                            .iter()
                            .map(|t| {
                                keys.map_or(Vec3::ONE, |k| {
                                    let v = sample_vec(&k.scale, *t, [1.; 3]);
                                    Vec3::new(v[1], v[2], v[0])
                                })
                            })
                            .collect(),
                    }
                })
                .collect();
            checks.push(json!({"name":name,"animation_id":animation.anim_id,"sequence_index":animation.seq_index,"move_speed":animation.move_speed,"blend_time":animation.blend_time,"looping":animation.looping,"duration":animation.duration,"samples":times.len(),"channels":if diagnostic_tracks {bones.len()*3} else {0},"event_count":animation.events.len()}));
            clips.push(DecodedClip {
                name,
                times,
                bones: tracks,
                events: animation.events.clone(),
            });
            animations.push(animation.clone());
        }
        prepared = Some(PreparedRig {
            skeleton: rig.skeleton.clone(),
            globals: rig.globals.to_vec(),
            animations: Arc::new(animations.into_iter().map(Arc::new).collect()),
            names: unique,
        });
    }
    let metadata = json!({"asset_format":"menilla-source-model-v1","bounds":{"min":lo.to_array(),"max":hi.to_array()},"clips":aliases,"menilla_pose_rig":live_pose && !bones.is_empty(),"validation":{"vertices":meshes.iter().map(|m|m.positions.len()).sum::<usize>(),"triangles":meshes.iter().map(|m|m.indices.len()/3).sum::<usize>(),"primitives":meshes.len(),"bones":bones.len(),"finite_geometry":true,"indices_in_range":true,"animations":checks},"render_state":{"source_batches_preserved":true}});
    Ok(DecodedModel {
        source_rig: prepared.map(Arc::new),
        source_info: None,
        meshes,
        textures,
        bones,
        clips,
        metadata,
    })
}

fn interval<T>(keys: &[(f32, T)], time: f32) -> Option<(usize, usize, f32)> {
    if keys.is_empty() {
        return None;
    }
    let end = keys.partition_point(|(t, _)| *t <= time);
    if end == 0 {
        return Some((0, 0, 0.));
    }
    if end == keys.len() {
        return Some((end - 1, end - 1, 0.));
    }
    let start = end - 1;
    let span = keys[end].0 - keys[start].0;
    Some((
        start,
        end,
        if span > 0. {
            (time - keys[start].0) / span
        } else {
            0.
        },
    ))
}
fn sample_vec(keys: &[(f32, [f32; 3])], time: f32, default: [f32; 3]) -> [f32; 3] {
    interval(keys, time).map_or(default, |(a, b, t)| {
        Vec3::from(keys[a].1)
            .lerp(Vec3::from(keys[b].1), t)
            .to_array()
    })
}
fn sample_quat(keys: &[(f32, [f32; 4])], time: f32) -> Quat {
    interval(keys, time).map_or(Quat::IDENTITY, |(a, b, t)| {
        Quat::from_array(keys[a].1).slerp(Quat::from_array(keys[b].1), t)
    })
}
