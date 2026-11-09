//! Shared source camera, animation, prop and display kernels. Hosts supply facts.
pub mod camera;
pub mod pose;
pub mod scene_assets;
pub mod scene_state;
pub mod source_blob_shadow;
pub mod source_body_facing;
pub mod source_body_state;
pub mod source_body_visibility;
pub mod source_camera_shake;
pub mod source_conform;
pub mod source_creature_animation;
pub mod source_doodads;
pub mod source_environment_config;
pub mod source_equipment;
pub mod source_footfall;
pub mod source_lighting;
pub mod source_model_shakes;
pub mod source_picking;
pub mod source_stream_window;
pub mod source_surface_feedback;
pub mod source_target_ring;
pub mod source_world_time;

/// Authored batch identity, shared by material, visibility and body bindings.
/// Canonical prefab nodes retain source order even when a mesh has no name.
pub fn source_batch_index(
    scene: &myth::prelude::Scene,
    node: myth::prelude::NodeHandle,
) -> Option<usize> {
    fn parse(name: &str) -> Option<usize> {
        name.strip_prefix("batch_")
            .and_then(|name| name.split('_').next())
            .or_else(|| name.strip_prefix("native_batch_"))?
            .parse()
            .ok()
    }
    scene
        .name(node)
        .and_then(parse)
        .or_else(|| scene.mesh(node).and_then(|mesh| parse(&mesh.name)))
}
pub mod source_render;
pub mod source_visibility;
pub mod wow_material_animation;

pub mod actor_pose;

pub mod source_input;

pub mod source_order;
pub mod source_zfill;
