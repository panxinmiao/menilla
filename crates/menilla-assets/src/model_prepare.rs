//! CPU M2 preparation over the pinned source parsers and live pose kernel.
//! Host-selected displays, skins, outfits and semantic clip names stay outside this module.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use anyhow::{ensure, Context, Result};
use benilla_formats::{
    BlpMipChain, Chain, GlobalSeqBone, ModelAnimation, PlayableAnim, RenderSubmesh, Skeleton,
};
use glam::{Mat4, Vec3};
use serde_json::{json, Value};
use std::collections::HashMap;

pub struct M2Source {
    pub skeleton: Skeleton,
    pub globals: Vec<GlobalSeqBone>,
    pub animations: Vec<ModelAnimation>,
    pub playable: Vec<PlayableAnim>,
}

pub struct AnimationAlias {
    pub name: String,
    pub requested_id: u16,
    pub direction_flags: u16,
    pub animation: ModelAnimation,
}
impl M2Source {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        Ok(Self {
            skeleton: benilla_formats::parse_m2_skeleton(bytes)?,
            globals: benilla_formats::parse_m2_global_sequence_bones(bytes),
            animations: benilla_formats::parse_m2_animations(bytes),
            playable: benilla_formats::parse_m2_playable_animation_lookup(bytes)?,
        })
    }

    /// A named host binding uses the file's own substitute before the requested id.
    /// This is ModelAnimations::resolve PATH 1 (0x711bf0), including its direction code.
    /// General animation requests/fallbacks remain the source runtime driver's concern.
    pub fn alias(&self, name: &str, requested_id: u16) -> Result<AnimationAlias> {
        let (resolved, direction) = self
            .playable
            .get(usize::from(requested_id))
            .map_or((requested_id, 0), |p| (p.resolved_id, p.dir_flags));
        let animation = self
            .animations
            .iter()
            .find(|a| a.anim_id == resolved)
            .with_context(|| {
                format!(
                    "required {name} AnimationData id {requested_id} resolves to absent {resolved}"
                )
            })?;
        Ok(AnimationAlias {
            name: name.to_owned(),
            requested_id,
            direction_flags: direction,
            animation: animation.clone(),
        })
    }

    /// Preserve raw file-order sequences and expose the host names as aliases.
    pub fn decode(
        &self,
        chain: &mut Chain,
        path: &str,
        bytes: &[u8],
        meshes: &[RenderSubmesh],
        textures: &HashMap<String, BlpMipChain>,
        aliases: &[AnimationAlias],
    ) -> Result<crate::DecodedModel> {
        ensure!(!self.skeleton.bones.is_empty(), "{path}: missing skeleton");
        ensure!(
            meshes.iter().all(|m| m.char_slot.is_none()),
            "{path}: unresolved character appearance"
        );
        let mut model = crate::decode_model_meshes(
            chain,
            meshes,
            Some(crate::ModelRig {
                skeleton: &self.skeleton,
                globals: &self.globals,
                animations: self
                    .animations
                    .iter()
                    .map(|a| {
                        let name = aliases
                            .iter()
                            .find(|alias| alias.animation.seq_index == a.seq_index)
                            .map_or_else(
                                || format!("source_seq_{}", a.seq_index),
                                |alias| alias.name.clone(),
                            );
                        (name, a)
                    })
                    .collect(),
            }),
            textures,
        )?;
        let mut bindings = serde_json::Map::new();
        for alias in aliases {
            if let Some(name) = model
                .source_rig
                .as_ref()
                .and_then(|r| r.names.get(&alias.animation.seq_index))
            {
                model.metadata["clips"][&alias.name] = json!(name);
            }
            let a = &alias.animation;
            bindings.insert(alias.name.clone(), json!({
                "requested_id":alias.requested_id,"resolved_id":a.anim_id,"direction_flags":alias.direction_flags,
                "sequence_index":a.seq_index,"duration":a.duration,"blend_time":a.blend_time,
                "move_speed":a.move_speed,"looping":a.looping,
            }));
        }
        model.metadata["animation_bindings"] = Value::Object(bindings);
        model.metadata["source_m2"] = json!(path);
        model.metadata["source_archive"] = json!(chain
            .find_file_archive(path)
            .map(|p| p.display().to_string()));
        model.metadata["source_bytes"] = json!(bytes.len());
        model.metadata["source_skeleton"] = skeleton_metadata(&self.skeleton);
        model.metadata["source_skeleton"]["flat_bake"] = json!(false);
        model.metadata["source_skeleton"]["hierarchy_preserved"] = json!(true);
        model
            .metadata
            .as_object_mut()
            .expect("model metadata")
            .extend(
                crate::decoded::model_lighting_metadata(bytes, &self.skeleton)
                    .as_object()
                    .expect("source light metadata")
                    .clone(),
            );
        crate::source_model_bounds::publish(
            &mut model.metadata,
            crate::source_model_bounds::source_bound(&self.animations, &self.playable, meshes),
        );
        let live_palette = requires_live_palette(&self.skeleton);
        model.metadata["rigid_billboards"] = json!(meshes.iter().enumerate().filter_map(|(batch,mesh)| mesh.billboard.as_ref().map(|card| json!({"batch":batch,"bone":card.bone,"kind":format!("{:?}",card.kind),"pivot_wow":card.pivot,"runtime":"Myth source-pivot rigid card, faced AfterAnimation"}))).collect::<Vec<_>>());
        model.metadata["palette_billboards"] = json!({"active":live_palette,"parent_arm_bones":self.skeleton.bones.iter().filter(|b|b.parent_arm.is_some()).count(),"welded_batches":meshes.iter().filter(|m|m.welded_billboard).count(),"runtime":"source hierarchy and weights retained; exact local affine palette replacement AfterAnimation"});
        if let Some(idle) = aliases.iter().find(|alias| alias.name == "idle") {
            model.metadata["idle_bounds"] =
                posed_bounds(meshes, &self.skeleton, &self.globals, &idle.animation)?;
        }
        crate::source_creature_animation::publish_animation_selection_metadata(
            chain,
            bytes,
            &self.animations,
            &mut model,
        )?;
        Ok(model)
    }
}

pub fn requires_live_palette(skeleton: &Skeleton) -> bool {
    skeleton
        .bones
        .iter()
        .any(|bone| bone.billboard.is_some() || bone.parent_arm.is_some())
}

pub fn skeleton_metadata(skeleton: &Skeleton) -> Value {
    let upper = skeleton
        .bones
        .iter()
        .position(|b| b.key_bone == 4)
        .or_else(|| skeleton.bones.iter().position(|b| b.key_bone == 6));
    json!({"space":"original M2 coordinates; Myth joints use axes [-y,z,-x]",
        "upper_body_root":upper,"upper_body_rule":"KeyBoneID 4 (SpineLow), else 6 (Head); source-parent descendants only",
        "bones":skeleton.bones.iter().enumerate().map(|(i,b)|json!({"index":i,"parent":b.parent,"key_bone":b.key_bone,
            "pivot_wow_xyz":b.pivot,"billboard":b.billboard.map(|k|format!("{k:?}")),"flat_joint":format!("m2_bone_{i}"),
            "parent_arm":b.parent_arm.map(|a|json!({"ignore_translate":a.ignore_translate,"basis":format!("{:?}",a.basis)}))})).collect::<Vec<_>>()})
}

/// Resolve an archive model name: WMO paths keep their own loader; M2 paths use
/// the source cache's byte cap, case and extension rules (0x706a50/0x707350).
pub fn model_file_name(source: &str) -> String {
    let path = source.replace('/', "\\");
    if path.to_ascii_lowercase().ends_with(".wmo") {
        path.to_ascii_lowercase()
    } else {
        benilla_formats::m2_file_name(&path).unwrap_or_else(|| {
            benilla_formats::m2_file_name(benilla_formats::ERROR_CUBE)
                .expect("source error cube is an M2 path")
        })
    }
}

/// Prepare a world placement with the source rig and material clocks intact.
/// WMO groups stay static; M2s retain one typed rig and only a compact lookup in metadata.
pub fn decode_placed_model(chain: &mut Chain, source: &str) -> Result<crate::DecodedModel> {
    let path = model_file_name(source);
    if path.ends_with(".wmo") {
        return decode_static_model(chain, &path);
    }
    let mut model = crate::decode_model(chain, &path, &[], true)?;
    if let Some(animation) = model
        .metadata
        .as_object_mut()
        .and_then(|metadata| metadata.remove("source_doodad_animation"))
    {
        model.metadata["source_doodad_playable_lookup"] = animation["playable_lookup"].clone();
    }
    model.metadata["source"] = json!(source);
    model.metadata["source_m2"] = json!(path);
    model.metadata["placed_model_live"] = json!(true);
    Ok(model)
}

/// Explicit static conversion for diagnostic/static-only hosts. Placed M2s use
/// decode_placed_model and retain their source clock instead of baking this pose.
pub fn decode_static_model(chain: &mut Chain, path: &str) -> Result<crate::DecodedModel> {
    let path = model_file_name(path);
    let path = path.as_str();
    if path.ends_with(".wmo") {
        return crate::scene::PreparedWmo::read_permissive(chain, path)?.decode_model(chain);
    }
    let mut meshes = benilla_formats::load_object_model(chain, path)?;
    let m2 = benilla_formats::m2_file_name(path);
    let mut parsed = None;
    if let Some(m2) = &m2 {
        let bytes = chain.read(m2)?;
        let source = M2Source::read(&bytes)?;
        let idle_id = source.playable.first().map_or(0, |p| p.resolved_id);
        if let Some(idle) = source
            .animations
            .iter()
            .find(|a| a.anim_id == idle_id)
            .or_else(|| source.animations.first())
        {
            let mut locals = crate::source_pose::sample_locals(&source.skeleton, idle, 0.);
            crate::source_pose::apply_globals(&mut locals, &source.globals, 0.);
            let pose = crate::source_pose::compose(&source.skeleton, &locals)?;
            for mesh in &mut meshes {
                if mesh.joints.len() != mesh.positions.len()
                    || mesh.weights.len() != mesh.positions.len()
                {
                    continue;
                }
                for i in 0..mesh.positions.len() {
                    let p = Vec3::from(mesh.positions[i]);
                    let n = mesh
                        .normals
                        .get(i)
                        .copied()
                        .map(Vec3::from)
                        .unwrap_or(Vec3::Z);
                    let (mut vp, mut vn) = (Vec3::ZERO, Vec3::ZERO);
                    for k in 0..4 {
                        let j = usize::from(mesh.joints[i][k]);
                        if let Some(mat) = pose.get(j) {
                            let skin = *mat
                                * Mat4::from_translation(-Vec3::from(
                                    source.skeleton.bones[j].pivot,
                                ));
                            vp += skin.transform_point3(p) * mesh.weights[i][k];
                            vn += skin.transform_vector3(n) * mesh.weights[i][k];
                        }
                    }
                    mesh.positions[i] = vp.to_array();
                    if let Some(normal) = mesh.normals.get_mut(i) {
                        *normal = vn.normalize_or_zero().to_array();
                    }
                }
                mesh.joints.clear();
                mesh.weights.clear();
            }
        }
        parsed = Some((bytes, source));
    }
    let mut model = crate::decode_model_meshes(chain, &meshes, None, &HashMap::new())?;
    model.metadata["source"] = json!(path);
    model.metadata["source_archive"] = json!(chain
        .find_file_archive(m2.as_deref().unwrap_or(path))
        .map(|p| p.display().to_string()));
    if let Some((bytes, source)) = parsed {
        model
            .metadata
            .as_object_mut()
            .expect("model metadata")
            .extend(
                crate::decoded::model_lighting_metadata(&bytes, &source.skeleton)
                    .as_object()
                    .expect("source light metadata")
                    .clone(),
            );
        crate::source_model_bounds::publish(
            &mut model.metadata,
            crate::source_model_bounds::source_bound(&source.animations, &source.playable, &meshes),
        );
    } else {
        crate::source_model_bounds::publish(
            &mut model.metadata,
            crate::source_model_bounds::source_bound(&[], &[], &meshes),
        );
    }
    Ok(model)
}

/// Decode already prepared source batches without re-reading a WMO root/groups.
pub fn decode_wmo_meshes(
    chain: &mut Chain,
    path: &str,
    meshes: &[RenderSubmesh],
) -> Result<crate::DecodedModel> {
    let mut model = crate::decode_model_meshes(chain, meshes, None, &HashMap::new())?;
    model.metadata["source"] = json!(path);
    model.metadata["source_archive"] = json!(chain
        .find_file_archive(path)
        .map(|p| p.display().to_string()));
    crate::source_model_bounds::publish(
        &mut model.metadata,
        crate::source_model_bounds::source_bound(&[], &[], meshes),
    );
    Ok(model)
}

/// Preview framing reads the same authored-parent sampler as live units, without a camera.
pub fn posed_bounds(
    meshes: &[RenderSubmesh],
    skeleton: &Skeleton,
    globals: &[GlobalSeqBone],
    idle: &ModelAnimation,
) -> Result<Value> {
    let mut locals = crate::source_pose::sample_locals(skeleton, idle, 0.);
    crate::source_pose::apply_globals(&mut locals, globals, 0.);
    let pose = crate::source_pose::compose(skeleton, &locals)?;
    let palette: Vec<_> = pose
        .iter()
        .zip(&skeleton.bones)
        .map(|(matrix, bone)| *matrix * Mat4::from_translation(-Vec3::from(bone.pivot)))
        .collect();
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for mesh in meshes {
        for (i, position) in mesh.positions.iter().enumerate() {
            let original = Vec3::from(*position);
            let point =
                if let (Some(joints), Some(weights)) = (mesh.joints.get(i), mesh.weights.get(i)) {
                    (0..4).fold(Vec3::ZERO, |sum, k| {
                        sum + palette[joints[k] as usize].transform_point3(original) * weights[k]
                    })
                } else {
                    original
                };
            let point = crate::wow_to_myth(point.to_array());
            min = min.min(point);
            max = max.max(point);
        }
    }
    ensure!(min.is_finite() && max.is_finite(), "nonfinite posed bounds");
    Ok(
        json!({"min":min.to_array(),"max":max.to_array(),"clip":"idle","time":0,
        "source":"skinned M2 pose including authored bone scale"}),
    )
}
