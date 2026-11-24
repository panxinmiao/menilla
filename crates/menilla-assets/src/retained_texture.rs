//! Same-device UI inputs whose pixels stay reserved until all readers release them.
use myth::renderer::{
    core::gpu::Tracked,
    graph::core::{RenderGraph, TextureDesc, TextureNodeId},
};
use std::sync::Arc;

struct Target {
    attachment: Tracked<wgpu::TextureView>,
    sample: Option<wgpu::TextureView>,
}

/// A leased UI texture. The producer may write the target again only once
/// it holds the sole lease. Keep consumer leases through queue submission.
#[derive(Clone)]
pub struct RetainedTextureView(Arc<Target>);

impl RetainedTextureView {
    pub fn new(texture: wgpu::Texture) -> Self {
        Self::from_texture(texture, None)
    }

    fn from_texture(texture: wgpu::Texture, sample_format: Option<wgpu::TextureFormat>) -> Self {
        let attachment = Tracked::new(texture.create_view(&Default::default()));
        let sample = sample_format.map(|format| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(format),
                ..Default::default()
            })
        });
        Self(Arc::new(Target { attachment, sample }))
    }

    /// Same-format FFX attachment and raw gamma-byte sampling view.
    pub fn srgb_output(device: &wgpu::Device, size: [u32; 2], label: &'static str) -> Self {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let sample_format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[sample_format],
        });
        Self::from_texture(texture, Some(sample_format))
    }

    pub fn view(&self) -> &wgpu::TextureView {
        self.0.sample.as_ref().unwrap_or(&self.0.attachment)
    }

    pub fn tracked_view(&self) -> &Tracked<wgpu::TextureView> {
        &self.0.attachment
    }

    pub fn texture(&self) -> &wgpu::Texture {
        self.0.attachment.texture()
    }

    /// True when a producer can reuse this input's backing target.
    pub fn can_overwrite(&self) -> bool {
        Arc::strong_count(&self.0) == 1
    }

    /// Import this producer-owned 2D single-sample output for its next write.
    pub fn import_attachment<'a>(
        &'a self,
        graph: &mut RenderGraph<'a>,
        name: &'static str,
    ) -> TextureNodeId {
        let texture = self.texture();
        graph.import_external_texture(
            name,
            TextureDesc::new_2d(
                texture.width(),
                texture.height(),
                texture.format(),
                texture.usage(),
            ),
            self.tracked_view(),
        )
    }
}

/// One rendering and one pending main frame may hold older images.
/// The producer can paint a third without copying either one.
#[derive(Default)]
pub struct RetainedTexturePool {
    targets: Vec<RetainedTextureView>,
    current: Option<usize>,
}

impl RetainedTexturePool {
    pub fn acquire(&mut self, create: impl FnOnce() -> RetainedTextureView) -> Option<usize> {
        if let Some(index) = self
            .targets
            .iter()
            .enumerate()
            .position(|(index, target)| self.current != Some(index) && target.can_overwrite())
        {
            return Some(index);
        }
        if self.targets.len() == 3 {
            return None;
        }
        let index = self.targets.len();
        self.targets.push(create());
        Some(index)
    }

    pub fn target(&self, index: usize) -> &RetainedTextureView {
        &self.targets[index]
    }

    pub fn publish(&mut self, index: usize) {
        debug_assert!(index < self.targets.len());
        self.current = Some(index);
    }

    pub fn current(&self) -> Option<RetainedTextureView> {
        self.current.map(|index| self.target(index).clone())
    }
}
