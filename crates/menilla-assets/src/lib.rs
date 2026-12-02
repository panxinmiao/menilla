//! Myth resource backend for the pinned benilla format parsers.
//! Source WoW coordinates, material selection and keyframe order remain upstream-owned.
pub mod billboard;
pub mod world_text;
pub mod retained_texture;
pub mod client_redress;
pub mod coords;
pub mod effects;
pub mod environment;
pub mod environment_data;
pub mod environment_extract;
pub mod material_animation;
mod model;
mod model_runtime;
#[cfg(feature = "scene-profile")]
pub use model_runtime::material_publication_profile_snapshot;
pub mod portrait;
pub mod scene;
pub mod source_attachments;
pub mod source_blood;
pub mod source_entity_light;
pub mod source_gameobject;
pub mod source_liquid;
pub mod source_wmo_fog;
pub mod source_wmo_portal;
pub mod source_world_lights;
pub use model_runtime::{
    EquipmentVisibility, InstanceAdmission, MaterialAnimationSnapshot, SharedSceneClock,
    SourceDespawnWrites, RoomMaterialSample, RoomMaterialSamples, bind_room_material_samples,
    arm_source_despawn_nodes, equipment_visibility, material_animation_snapshots,
    placed_model_constant_publication, prepare_source_despawns, set_source_highlight_nodes,
    source_despawn_constant_alphas,
    source_teardown_fade_alpha,
};
pub mod model_lighting;
pub mod model_material;
pub mod source_light_gpu;
pub mod source_prop_light;
pub mod source_terrain;
pub mod static_gx;
pub mod surface_material;
mod terrain_data;
pub mod terrain_packing;
#[cfg(not(target_arch = "wasm32"))]
pub mod trace;
pub use model::{
    decode_model, decode_pane_display, load_character_model, load_doodad_model_with_lighting, load_model,
    load_model_with_lighting, load_model_with_skins, publish_appearance,
    publish_decoded_appearance, publish_decoded_appearance_source, publish_decoded_model,
    publish_model, publish_model_scoped, publish_model_scoped_source, publish_prepared_wmo,
    set_unit_display_metadata, CharacterAppearance, ModelClip, ModelSourceInfo, PublishedModel,
    UnitDisplayFacts, MaterialTrackUniforms, ModelInstanceParts, PublishedModelBatch,
};
pub use source_terrain::PublishedTerrainTile;
pub use terrain_packing::LayerCache;

use anyhow::Result;
use benilla_formats::{Chain, ChunkMesh};
use glam::Vec3;
use myth::assets::AssetServer;
use std::sync::Arc;

/// The shared parser/UI source pin. Adapted kernels keep their own provenance.
pub fn upstream_revision() -> &'static str {
    static SOURCE: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    SOURCE.get_or_init(|| {
        serde_json::from_str(include_str!("../../../UPSTREAM.json"))
            .expect("UPSTREAM.json is compiled repository metadata")
    })["commit"]
        .as_str()
        .expect("UPSTREAM.json records a source revision")
}

/// WoW yards into Myth's Y-up render space. The determinant is +1.
pub fn wow_to_myth(p: [f32; 3]) -> Vec3 {
    Vec3::new(-p[1], p[2], -p[0])
}
pub fn myth_to_wow(p: Vec3) -> [f32; 3] {
    [-p.z, -p.x, p.y]
}

/// Publish the original MCNK meshes and authored layer/alpha/shadow arrays.
pub fn publish_terrain_tile(
    chain: &mut Chain,
    chunks: &[ChunkMesh],
    source_path: &str,
    assets: &AssetServer,
    origin: Vec3,
    lights: Arc<source_light_gpu::SourceLightBindings>,
) -> Result<PublishedTerrainTile> {
    let tile = terrain_packing::build_tile(chain, source_path, chunks)?;
    source_terrain::publish_tile(assets, &tile, origin, lights)
}

pub fn publish_terrain_tile_cached(
    chain: &mut Chain,
    chunks: &[ChunkMesh],
    source_path: &str,
    assets: &AssetServer,
    origin: Vec3,
    lights: Arc<source_light_gpu::SourceLightBindings>,
    cache: &mut LayerCache,
) -> Result<PublishedTerrainTile> {
    let tile = terrain_packing::build_tile_cached(chain, source_path, chunks, cache)?;
    source_terrain::publish_tile(assets, &tile, origin, lights)
}

pub mod addon_files;
pub mod material_contract;
pub mod source_auras;
pub mod source_blob_shadow;
pub mod source_creature_animation;
pub mod source_pick;

pub mod decoded;
pub mod wire;
pub use decoded::{
    decode_model_meshes, decode_model_meshes_with_diagnostic_tracks, set_model_source_rig,
    DecodedBone, DecodedBoneTrack, DecodedClip, DecodedModel, DecodedTexture, ModelRig,
    NativeAppearance, PreparedRig,
};

pub mod appearance;
pub use appearance::CharacterAppearanceRequest;

pub mod source_cache;
pub mod source_model_bounds;
pub mod spell_visual;

pub mod model_prepare;
pub mod source_pose;

#[cfg(feature = "ui")]
pub mod ui;

pub mod source_order_metadata;
