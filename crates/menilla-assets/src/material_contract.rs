//! WoW material semantics at the Myth publication boundary.
//!
//! AlphaKey is ported from benilla 7a403d0506fc4958f9aedb1f358d8032e3720240:
//! assets/materials.rs and shaders/wow_model.wgsl. See ../UPSTREAM.json.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! This is the static, unfaded, single-stage coverage contract, not a replacement
//! for the source lighting, stage chain or animated fade-twin implementation.
use crate::DecodedModel;
use benilla_formats::{ModelBlend, RenderSubmesh};
use serde::Serialize;
use std::{borrow::Cow, collections::BTreeMap};

/// Source Blend_AlphaKey hard cutoff. Equality survives the test.
pub const VANILLA_ALPHA_KEY_REF: f32 = 224.0 / 255.0;

pub fn alpha_test(mesh: &RenderSubmesh) -> f32 {
    if mesh.blend == ModelBlend::AlphaTest {
        VANILLA_ALPHA_KEY_REF
    } else {
        0.0
    }
}

/// WMO MOCV.a describes lighting, not coverage. The source fragment shader
/// re-samples texel alpha after Bevy has multiplied the vertex colour into it.
/// Myth's shared main/depth/shadow coverage can express the same static result
/// by leaving vertex alpha neutral in the GPU copy. Preserve the decoded MOCV
/// (including RGB) for subsequent source lighting migration.
pub fn vertex_colors_for_publication(mesh: &RenderSubmesh) -> Cow<'_, [[f32; 4]]> {
    if mesh.blend == ModelBlend::AlphaTest
        && mesh.wmo_batch.is_some()
        && mesh.vertex_colors.iter().any(|color| color[3] != 1.0)
    {
        Cow::Owned(
            mesh.vertex_colors
                .iter()
                .map(|color| [color[0], color[1], color[2], 1.0])
                .collect(),
        )
    } else {
        Cow::Borrowed(&mesh.vertex_colors)
    }
}

#[derive(Debug, Default, Serialize)]
pub struct MaterialCapabilityReport {
    pub batches: usize,
    /// Uses the source fullbright surface program and real GPU blend factors.
    /// This does not certify scene fog or the final HDR/composition boundary.
    pub source_fullbright_surface_batches: usize,
    /// Requires the client's node-owned clock adapter after instantiation.
    pub source_material_animation_batches: usize,
    pub alpha_key_batches: usize,
    /// Eligible for the static coverage slice, NOT full material equivalence.
    pub static_single_stage_alpha_key_batches: usize,
    pub wmo_alpha_key_batches: usize,
    pub wmo_coverage_alpha_vertices_corrected: usize,
    /// Per-batch feature counts; a batch can have more than one outstanding feature.
    pub pending_alpha_key_features: BTreeMap<&'static str, usize>,
    /// Other known compatibility mappings remain explicit for subsequent slices.
    pub pending_material_features: BTreeMap<&'static str, usize>,
}

/// Diagnostic inventory of the current publication path. The independent raw
/// asset probe retains the full source fields; this report identifies consumers
/// that still do not implement their semantics. It does not mutate decoded data.
pub fn inspect(model: &DecodedModel) -> MaterialCapabilityReport {
    let mut report = MaterialCapabilityReport::default();
    for mesh in &model.meshes {
        report.batches += 1;
        let surface = crate::surface_material::uses_source_surface(mesh);
        if surface {
            report.source_fullbright_surface_batches += 1;
            *report
                .pending_material_features
                .entry("scene_fog_and_final_gamma_composition")
                .or_default() += 1;
        }
        let animated = mesh.alpha_anim.is_some()
            || mesh.uv_anim.is_some()
            || mesh.uv_seq.is_some()
            || mesh.uv_rot_seq.is_some()
            || mesh.uv_scale_seq.is_some()
            || mesh.rgb_anim.is_some()
            || mesh.rgb_seq.is_some();
        if surface && animated {
            report.source_material_animation_batches += 1;
        }
        let mask = mesh.blend == ModelBlend::AlphaTest;
        let mut pending = false;
        for (feature, present, affects_coverage) in [
            ("stage1", mesh.stage1.is_some() && !surface, true),
            (
                "alpha_animation_and_fade_twin",
                mesh.alpha_anim.is_some() && !surface,
                true,
            ),
            ("uv_animation", mesh.uv_anim.is_some() && !surface, true),
            ("uv_sequence", mesh.uv_seq.is_some() && !surface, true),
            ("uv_rotation", mesh.uv_rot_seq.is_some() && !surface, true),
            ("uv_scale", mesh.uv_scale_seq.is_some() && !surface, true),
            ("environment_uv", mesh.env_map && !surface, true),
            (
                "rgb_animation",
                (mesh.rgb_anim.is_some() || mesh.rgb_seq.is_some()) && !surface,
                false,
            ),
            ("additive_blend", mesh.additive && !surface, true),
            (
                "modulate_blend",
                !surface && matches!(mesh.blend, ModelBlend::Mod | ModelBlend::Mod2x),
                false,
            ),
            ("wmo_lighting", mesh.wmo_batch.is_some(), false),
            ("sidn_emission", mesh.sidn.is_some(), false),
            ("window_lighting", mesh.window, false),
        ] {
            if present {
                *report.pending_material_features.entry(feature).or_default() += 1;
                if mask && affects_coverage {
                    *report
                        .pending_alpha_key_features
                        .entry(feature)
                        .or_default() += 1;
                    pending = true;
                }
            }
        }
        if mask {
            report.alpha_key_batches += 1;
            // The source BLP mip chain is retained. A one-level nontrivial image
            // currently asks Myth to generate mips: do not certify that sampling
            // as a source-authored mip chain.
            if mesh
                .texture
                .as_ref()
                .and_then(|path| model.textures.get(path))
                .is_some_and(|texture| {
                    texture.mips.len() == 1 && (texture.width > 1 || texture.height > 1)
                })
            {
                *report
                    .pending_alpha_key_features
                    .entry("generated_mips")
                    .or_default() += 1;
                pending = true;
            }
            if mesh.wmo_batch.is_some() {
                report.wmo_alpha_key_batches += 1;
                report.wmo_coverage_alpha_vertices_corrected += mesh
                    .vertex_colors
                    .iter()
                    .filter(|color| color[3] != 1.0)
                    .count();
            }
            if !pending && !animated && mesh.stage1.is_none() && !mesh.env_map {
                report.static_single_stage_alpha_key_batches += 1;
            }
        }
    }
    report
}
