//! Myth GPU adapter for pinned benilla FFXGlow.
//! The caller must provide an unresolved gamma-valued HDR scene, after world
//! effects and before UI. This cannot repair an earlier per-draw saturation or
//! accept already tone-mapped linear colour. See ../provenance.json.
#[path = "gpu.rs"]
mod gpu;
#[path = "graph.rs"]
pub mod graph;
#[path = "state.rs"]
pub mod state;
pub use gpu::{FfxExit, SourceFfxGpu};
pub use state::{frame, FfxFrame, FfxGlow, FfxInput, FfxState, FfxSwitches, GlueFfx};

/// Establish the source view contract before reading its projection or composing.
/// HighFidelity supplies the gamma HDR lane and the pre-transparent hook. FXAA
/// keeps it single-sample and unjittered, matching the source effect matrices.
pub fn configure_source_view(engine: &mut myth::prelude::Engine) {
    engine
        .renderer
        .set_render_path(myth::renderer::RenderPath::HighFidelity);
    if let Some(scene) = engine.scene_manager.active_scene_mut() {
        configure_source_scene(scene);
    }
}

pub fn configure_source_scene(scene: &mut myth::prelude::Scene) {
    scene.edit_main_camera_bundle(|_, camera| {
        if !matches!(camera.aa_mode, myth::resources::AntiAliasingMode::FXAA(_)) {
            camera.set_aa_mode(myth::resources::AntiAliasingMode::fxaa());
        }
    });
}
