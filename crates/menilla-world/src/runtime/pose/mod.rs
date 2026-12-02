//! Source-space pose sampling shared by world props, units and equipment.
pub use menilla_assets::source_pose as math;
use anyhow::Result;
use benilla_formats::{GlobalSeqBone, ModelAnimation, Skeleton};
use myth::prelude::*;

/// Equipment uses the exact source bone sampler already used by units; these
/// matrices remain in authored WoW model space, before the attachment frame.
#[derive(Default)]
pub struct EquipmentPose {
    previous: Option<Vec<math::Local>>,
}
impl EquipmentPose {
    pub fn sample(
        &mut self,
        skeleton: &Skeleton,
        globals: &[GlobalSeqBone],
        clip: &ModelAnimation,
        time: f32,
        global_time: f32,
    ) -> Result<Vec<Mat4>> {
        self.sample_prop(skeleton, globals, Some(clip), time, f64::from(global_time), None)
    }
    /// Placed doodads use this same kernel, including camera-facing bones;
    /// a global-only host has no armed sequence and starts from source rest.
    pub fn sample_prop(
        &mut self,
        skeleton: &Skeleton,
        globals: &[GlobalSeqBone],
        clip: Option<&ModelAnimation>,
        time: f32,
        global_time: f64,
        view: Option<(Affine3A, Affine3A)>,
    ) -> Result<Vec<Mat4>> {
        self.sample_with_overlay(skeleton, globals, clip, time, global_time, view, |_| {})
    }

    pub(crate) fn sample_with_overlay(
        &mut self,
        skeleton: &Skeleton,
        globals: &[GlobalSeqBone],
        clip: Option<&ModelAnimation>,
        time: f32,
        global_time: f64,
        view: Option<(Affine3A, Affine3A)>,
        overlay: impl FnOnce(&mut [math::Local]),
    ) -> Result<Vec<Mat4>> {
        let mut locals = clip.map_or_else(||math::rest_locals(skeleton), |clip|math::sample_locals(skeleton,clip,time));
        overlay(&mut locals);
        if let Some(previous) = &self.previous {
            for (local, previous) in locals.iter_mut().zip(previous) {
                local.keep_unkeyed(previous);
            }
        }
        math::apply_globals(&mut locals, globals, global_time);
        let result = math::compose_with_view(skeleton, &locals, view);
        self.previous = Some(locals);
        result
    }
}


/// A passive node-owned readback of the host's weighted pose sequence.
/// It owns no clock and writes no palette; material hosts sample this same source.
pub type MaterialSequence = std::sync::Arc<dyn Fn() -> Option<(usize, f32)> + Send + Sync>;
struct SequenceReadback(MaterialSequence);
impl SceneLogic for SequenceReadback {
    fn update(&mut self, _scene: &mut Scene, _input: &myth::resources::Input, _dt: f32) {}
}
pub fn install_material_reader(scene: &mut Scene, root: NodeHandle, read: MaterialSequence) -> Result<()> {
    let mut metadata = myth::scene::BehaviorMetadata::new(format!("source-pose-material-reader-{root:?}"));
    metadata.owner = myth::scene::BehaviorOwner::Node(root);
    metadata.enabled = false;
    scene.add_behavior(metadata, SequenceReadback(read))?;
    Ok(())
}
pub fn material_sequence_reader(scene: &Scene, root: NodeHandle) -> Option<MaterialSequence> {
    let id = format!("source-pose-material-reader-{root:?}");
    scene
        .behavior_instances()
        .find(|entry| entry.metadata().id == id)
        .and_then(|entry| (entry.logic() as &dyn std::any::Any).downcast_ref::<SequenceReadback>())
        .map(|entry| entry.0.clone())
}
