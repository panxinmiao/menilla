//! Pre-water native effect adapter for the standalone source blob core.
use crate::runtime::{
    camera::collision::CollisionWorld,
    source_blob_shadow::{BlobSubject, SourceBlobShadows},
};
use anyhow::{Context, Result};
use benilla_formats::Chain;
use menilla_assets::{
    effects::{FxTexture, WowEffectPass},
    source_blob_shadow::SHADOW_TEXTURE,
};
use myth::prelude::*;
use std::cell::OnceCell;

pub(crate) struct BlobDraw {
    shadows: SourceBlobShadows,
    pass: OnceCell<Option<WowEffectPass>>,
    vertices: usize,
}
impl Default for BlobDraw {
    fn default() -> Self {
        Self {
            // The native collision publication and actor poses share scene-local coordinates.
            shadows: SourceBlobShadows::new(None, Vec3::ZERO),
            pass: OnceCell::new(),
            vertices: 0,
        }
    }
}
impl BlobDraw {
    pub(crate) fn hide(&mut self) {
        self.vertices = 0;
    }

    pub(crate) fn update<'a>(
        &mut self,
        chain: &Chain,
        scene: &Scene,
        collision: (&CollisionWorld, u64),
        depth_bias: i32,
        subjects: impl IntoIterator<Item = (BlobSubject<'a>, f32)>,
    ) {
        self.hide();
        let Some((view, camera)) = scene.main_camera_bundle() else {
            return;
        };
        let Some(vp) = camera.unjittered_view_projection_for_world(
            &Affine3A::from_rotation_translation(view.rotation, view.position),
        ) else {
            return;
        };
        self.shadows
            .sync_resident(scene, collision.0, collision.1, subjects);
        let frame =
            self.shadows
                .frame_with_bias(0, view.position, view.rotation * Vec3::NEG_Z, depth_bias);
        if frame.batches.is_empty() {
            return;
        }
        self.pass.get_or_init(|| match texture(chain) {
            Ok(texture) => Some(WowEffectPass::new(vec![texture])),
            Err(error) => {
                log::warn!("source blob shadow texture: {error:#}");
                None
            }
        });
        if let Some(pass) = self.pass.get_mut().and_then(Option::as_mut) {
            self.vertices = frame.batches[0].vertices.len();
            pass.set_frame(frame, vp.to_cols_array_2d());
        }
    }

    pub(crate) fn vertex_count(&self) -> usize {
        self.vertices
    }

    pub(crate) fn pass_mut(&mut self) -> Option<&mut WowEffectPass> {
        if self.vertices == 0 {
            return None;
        }
        self.pass.get_mut()?.as_mut()
    }
}

fn texture(chain: &Chain) -> Result<FxTexture> {
    let decoded = benilla_blp::decode(&chain.read(SHADOW_TEXTURE)?)?;
    let mut mips = decoded.mips.into_iter();
    let base = mips.next().context("empty source blob shadow texture")?;
    Ok(FxTexture {
        width: base.width,
        height: base.height,
        rgba: base.rgba,
        mipmaps: mips.map(|m| m.rgba).collect(),
    })
}
