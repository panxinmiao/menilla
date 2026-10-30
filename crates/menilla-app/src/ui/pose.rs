//! Offscreen UI file panes use the original M2 local/global/parent sampling kernel.
use anyhow::Result;
use benilla_formats::{GlobalSeqBone, ModelAnimation, Skeleton};
use myth::prelude::*;
use menilla_world::runtime::pose::math;
pub(super) fn sample_offworld_palette(
    skeleton: &Skeleton,
    clip: Option<&ModelAnimation>,
    globals: &[GlobalSeqBone],
    cursor: f32,
    clock: f32,
) -> Result<Vec<Mat4>> {
    let mut locals = clip.map_or_else(
        || math::rest_locals(skeleton),
        |a| math::sample_locals(skeleton, a, cursor),
    );
    math::apply_globals(&mut locals, globals, clock);
    let pose = math::compose_with_view(skeleton, &locals, None)?;
    Ok(pose
        .into_iter()
        .zip(&skeleton.bones)
        .map(|(p, b)| p * Mat4::from_translation(-Vec3::from_array(b.pivot)))
        .collect())
}
