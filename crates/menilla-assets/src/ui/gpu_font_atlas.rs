//! Pinned ui_text/engine/gpu.rs backend: one stable sheet, framed sub-rect writes.
//! Uses Myth's prepare-phase queue, never uploads through Scene or a new texture per glyph.
use super::super::source_text::{CellUpload, SHEET_SIZE};
use super::{Gpu, GpuTexture};
use myth::renderer::graph::core::PrepareContext;
use std::sync::Arc;
impl Gpu {
    pub(super) fn ensure_font_atlas(&mut self, device: &wgpu::Device) -> &GpuTexture {
        self.font_atlas.get_or_insert_with(|| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Source WoW font atlas"),
                size: wgpu::Extent3d {
                    width: SHEET_SIZE,
                    height: SHEET_SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // This pass composes directly in authored gamma bytes. The source
                // samples sRGB then encodes; using raw bytes is that exact identity.
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Source WoW font atlas group"),
                layout: &self.texture_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.map_sampler),
                    },
                ],
            });
            GpuTexture {
                _texture: texture,
                group,
            }
        })
    }

    pub(super) fn publish_font_cells(
        &mut self,
        ctx: &mut PrepareContext<'_>,
        batches: &[Arc<[CellUpload]>],
        needed: bool,
    ) {
        if !needed && batches.is_empty() {
            return;
        }
        let atlas = self.ensure_font_atlas(ctx.device);
        for cell in batches.iter().flat_map(|batch| batch.iter()) {
            ctx.queue_writes.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &atlas._texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: cell.x,
                        y: cell.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &cell.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(cell.w * 4),
                    rows_per_image: Some(cell.h),
                },
                wgpu::Extent3d {
                    width: cell.w,
                    height: cell.h,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
}
