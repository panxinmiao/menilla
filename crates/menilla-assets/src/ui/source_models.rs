//! File-pane semantics from benilla 7a403d0506fc4958f9aedb1f358d8032e3720240 ui_models.
//! Orthographic file panes retain the source pose, material and painter laws.
//! Emitter owners are handed to the requested-pane scene adapter after metadata
//! residency; an invisible model definition does not create a render request.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::model_material::{AlphaLane, MaterialContext, ModelMaterialContract, ShadeSelector};
use anyhow::{Context, Result};
use benilla_formats::{Chain, GlobalSeqBone, ModelAnimation, RenderSubmesh, Skeleton};
use benilla_ui::widget::{FrameHandle, ModelFileFacts, SequenceFacts};
use bytemuck::{Pod, Zeroable};
use myth::math::{Mat3, Mat4, Quat, Vec3};
use std::{collections::HashMap, sync::Arc};

pub const TEXTURE_BASE: usize = usize::MAX - 4096;
pub fn texture_slot(id: usize) -> Option<usize> {
    (TEXTURE_BASE..TEXTURE_BASE + 512)
        .contains(&id)
        .then(|| id - TEXTURE_BASE)
}
pub struct Model {
    pub path: String,
    pub meshes: Vec<RenderSubmesh>,
    pub textures: HashMap<String, super::DecodedTexture>,
    pub skeleton: Skeleton,
    pub clips: Vec<ModelAnimation>,
    pub globals: Vec<GlobalSeqBone>,
    pub facts: ModelFileFacts,
    pub scene_effects: bool,
}
impl Model {
    pub fn load(chain: &Chain) -> Result<Arc<Self>> {
        Self::load_file(chain, super::COOLDOWN)
    }
    pub fn load_file(chain: &Chain, raw_path: &str) -> Result<Arc<Self>> {
        let path = benilla_formats::m2_file_name(raw_path).context("UI M2 path")?;
        let bytes = chain.read(&path)?;
        let clips = benilla_formats::parse_m2_animations(&bytes);
        let bounds = benilla_formats::parse_m2_bounds(&bytes)?;
        let skeleton = benilla_formats::parse_m2_skeleton(&bytes)?;
        let globals = benilla_formats::parse_m2_global_sequence_bones(&bytes);
        let scene_effects = !benilla_formats::parse_m2_particle_emitters(&bytes)?.is_empty()
            || !benilla_formats::parse_m2_ribbon_emitters(&bytes)?.is_empty();
        let directory = path.rsplit_once('\\').map_or("", |(dir, _)| dir);
        let meshes = benilla_formats::parse_m2_render_submeshes(&bytes, directory, &[])?;
        let mut textures = HashMap::new();
        for mesh in &meshes {
            for path in mesh
                .texture
                .iter()
                .chain(mesh.stage1.iter().filter_map(|s| s.texture.as_ref()))
            {
                if textures.contains_key(path) {
                    continue;
                }
                let image = benilla_blp::decode(&chain.read(path)?)?;
                let first = image.mips.first().context("empty UI model texture")?;
                textures.insert(
                    path.clone(),
                    super::DecodedTexture {
                        width: first.width,
                        height: first.height,
                        mips: image.mips.into_iter().map(|m| m.rgba).collect(),
                    },
                );
            }
        }
        let facts = ModelFileFacts {
            sequences: clips
                .iter()
                .map(|s| SequenceFacts {
                    anim_id: s.anim_id,
                    duration_ms: s.end_ms.saturating_sub(s.start_ms),
                    looping: s.looping,
                })
                .collect(),
            bbox: (bounds.bbox_min, bounds.bbox_max),
            cameras: benilla_formats::parse_m2_pane_cameras(&bytes).len() as u32,
        };
        Ok(Arc::new(Self {
            path,
            meshes,
            textures,
            skeleton,
            clips,
            globals,
            facts,
            scene_effects,
        }))
    }
    pub fn frame(
        &self,
        request: &Request,
        pane: &benilla_ui::script::ModelPaneFrame,
    ) -> Result<Frame> {
        let clip = pane
            .play
            .and_then(|p| self.clips.iter().find(|c| c.anim_id == p.anim_id));
        let slot = clip.map(|c| c.seq_index);
        let cursor = pane.play.map_or(0., |p| p.cursor_ms as f32 / 1000.);
        let clock = pane.clock_ms as f64 / 1000.;
        let palette = super::pose::sample_offworld_palette(
            &self.skeleton,
            clip,
            &self.globals,
            cursor,
            clock as f32,
        )?;
        let rotation = Quat::from_rotation_z(request.facing);
        let mut batches = Vec::new();
        for (index, mesh) in self.meshes.iter().enumerate() {
            let alpha = mesh
                .alpha_anim
                .as_ref()
                .map_or(1., |a| a.sample(slot, cursor, clock));
            if alpha <= 0. {
                continue;
            }
            // ui_models::build_tile always obtains the steady material, even when the
            // authored alpha changes. It does not ask the world for a placement-fade twin.
            let mut contract = ModelMaterialContract::from_mesh(
                mesh,
                MaterialContext {
                    shade: ShadeSelector::Rig,
                    batch_order: (index + 1).min(u16::MAX as usize) as u16,
                    ..Default::default()
                },
            );
            contract.uniforms.clutter_fade[2] = ((contract.markers() & !(7 << 4))
                | ((benilla_formats::FogPolicy::Off as u16) << 4))
                as f32;
            let (uv, affine) = uv_rows(mesh, slot, cursor, clock);
            let (stage1_uv, stage1_affine) = crate::model_material::accepted_stage1(mesh)
                .filter(|s| !s.env_map)
                .map_or(([0.0; 2], [0.0; 4]), |s| {
                    uv_channel_rows(
                        s.uv_anim.as_deref(),
                        s.uv_seq.as_deref(),
                        s.uv_rot_seq.as_deref(),
                        s.uv_scale_seq.as_deref(),
                        slot,
                        cursor,
                        clock,
                    )
                });
            let u = contract.uniforms;
            let mut rows = [
                u.clutter_fade,
                u.model_flags,
                u.sun_scale,
                u.tint,
                u.sidn,
                u.anim_slots,
                u.stage1,
                [uv[0], uv[1], 0., 0.],
                affine,
                [1., 1., 1., alpha],
                [
                    contract.alpha_reference.unwrap_or(0.),
                    u8::from(!mesh.vertex_colors.is_empty()) as f32,
                    0.,
                    0.,
                ],
                [stage1_uv[0], stage1_uv[1], 0.0, 0.0],
                stage1_affine,
            ];
            // A pane's model tag quantizes alpha to six bits before the fragment reads it.
            rows[9][3] = ((alpha.min(1.) * 63.).round() as u32).max(1) as f32 / 63.;
            let mut vertices = Vec::with_capacity(mesh.indices.len());
            for &id in &mesh.indices {
                let i = id as usize;
                let p = Vec3::from_array(mesh.positions[i]);
                let n = mesh
                    .normals
                    .get(i)
                    .copied()
                    .map(Vec3::from_array)
                    .unwrap_or(Vec3::Z);
                let skin = match (mesh.joints.get(i), mesh.weights.get(i)) {
                    (Some(j), Some(w)) => j.iter().zip(w).fold(Mat4::ZERO, |m, (&j, &w)| {
                        m + palette.get(j as usize).copied().unwrap_or(Mat4::IDENTITY) * w
                    }),
                    _ => Mat4::IDENTITY,
                };
                let p = rotation * skin.transform_point3(p) * request.px_per_unit
                    + request.position * request.pos_px_per_unit;
                let basis = Mat3::from_mat4(skin);
                let n = if basis.determinant().abs() > 1e-12 {
                    rotation * (basis.inverse().transpose() * n).normalize_or_zero()
                } else {
                    Vec3::ZERO
                };
                let view = p - Vec3::new(
                    request.size[0] as f32 * 0.5,
                    request.size[1] as f32 * 0.5,
                    1000.,
                );
                vertices.push(Vertex {
                    position: [
                        p.x / request.size[0] as f32 * 2. - 1.,
                        p.y / request.size[1] as f32 * 2. - 1.,
                        (1000. + p.z) / (2000. - 0.1),
                    ],
                    uv: mesh.uvs[i],
                    uv1: mesh.uvs2.get(i).copied().unwrap_or([0.0; 2]),
                    normal: n.to_array(),
                    view: view.to_array(),
                    color: mesh.vertex_colors.get(i).copied().unwrap_or([1.; 4]),
                });
            }
            batches.push(Batch {
                index,
                contract,
                rows,
                vertices,
            });
        }
        // The root of every batch has the same view depth. Source transparent depth_bias
        // then preserves the file's batch rung; opaque/masked batches run first.
        batches.sort_by(|a, b| {
            (a.contract.alpha_lane == AlphaLane::Blend)
                .cmp(&(b.contract.alpha_lane == AlphaLane::Blend))
                .then(
                    a.contract
                        .transparent_sort_bias
                        .total_cmp(&b.contract.transparent_sort_bias),
                )
        });
        Ok(Frame {
            size: request.size,
            batches,
        })
    }
}
#[derive(Clone)]
pub struct Request {
    pub model: Arc<Model>,
    pub handle: FrameHandle,
    pub size: [u32; 2],
    pub px_per_unit: f32,
    pub pos_px_per_unit: f32,
    pub position: Vec3,
    pub facing: f32,
}
#[derive(Clone)]
pub struct Frame {
    pub size: [u32; 2],
    pub batches: Vec<Batch>,
}
#[derive(Clone)]
pub struct Batch {
    pub index: usize,
    pub contract: ModelMaterialContract,
    pub rows: [[f32; 4]; 13],
    pub vertices: Vec<Vertex>,
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub uv1: [f32; 2],
    pub normal: [f32; 3],
    pub view: [f32; 3],
    pub color: [f32; 4],
}

// ui_models::UvPart::write_rows + mat_anim_table::affine_row, with the seed added
// back here because this backend has one direct uniform instead of two table slots.
fn uv_rows(
    mesh: &RenderSubmesh,
    slot: Option<usize>,
    cursor: f32,
    clock: f64,
) -> ([f32; 2], [f32; 4]) {
    uv_channel_rows(
        mesh.uv_anim.as_ref(),
        mesh.uv_seq.as_ref(),
        mesh.uv_rot_seq.as_ref(),
        mesh.uv_scale_seq.as_ref(),
        slot,
        cursor,
        clock,
    )
}

fn uv_channel_rows(
    single: Option<&benilla_formats::UvAnim>,
    sequences: Option<&benilla_formats::SeqLoops<[f32; 2]>>,
    rotation: Option<&benilla_formats::SeqLoops<[f32; 4]>>,
    scaling: Option<&benilla_formats::SeqLoops<[f32; 2]>>,
    slot: Option<usize>,
    cursor: f32,
    clock: f64,
) -> ([f32; 2], [f32; 4]) {
    let seed = single.map_or([0.; 2], |a| a.sample(0.));
    let animated =
        single.is_some() || sequences.is_some() || rotation.is_some() || scaling.is_some();
    let uv = if animated && (single.is_some() || sequences.is_some()) {
        let v = match (sequences, single) {
            (Some(s), _) => s
                .seq(slot)
                .map_or([0.; 2], |a| a.sample(a.clock(cursor, clock))),
            (None, Some(a)) => a.sample(a.clock(cursor, clock)),
            _ => [0.; 2],
        };
        [
            (v[0] * 4096.).round() / 4096. - seed[0] + seed[0],
            (v[1] * 4096.).round() / 4096. - seed[1] + seed[1],
        ]
    } else {
        seed
    };
    let q = rotation
        .and_then(|s| s.seq(slot))
        .map_or([0., 0., 0., 1.], |a| a.sample(a.clock(cursor, clock)));
    let scale = scaling
        .and_then(|s| s.seq(slot))
        .map_or([1.; 2], |a| a.sample(a.clock(cursor, clock)));
    let (cos, sin) = benilla_formats::rotation_2x2(q);
    (uv, [cos - 1., sin, scale[0] - 1., scale[1] - 1.])
}
