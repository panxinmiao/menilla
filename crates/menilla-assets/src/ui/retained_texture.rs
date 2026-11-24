//! Same-device UI inputs whose pixels stay reserved until all readers release them.
use myth::renderer::core::gpu::Tracked;
use std::sync::Arc;

/// A leased UI texture. The producer may write the target again only once
/// it holds the sole lease. Keep consumer leases through queue submission.
#[derive(Clone)]
pub struct RetainedTextureView(Arc<Tracked<wgpu::TextureView>>);

impl RetainedTextureView {
    pub fn new(texture: wgpu::Texture) -> Self {
        let view = texture.create_view(&Default::default());
        Self(Arc::new(Tracked::new(view)))
    }

    pub fn view(&self) -> &wgpu::TextureView {
        self.tracked_view()
    }

    pub fn tracked_view(&self) -> &Tracked<wgpu::TextureView> {
        &self.0
    }

    /// True when a producer can reuse this input's backing target.
    pub fn can_overwrite(&self) -> bool {
        Arc::strong_count(&self.0) == 1
    }
}
