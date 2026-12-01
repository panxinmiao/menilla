//! Viewer host publication into the shared Menilla UI renderer.
use super::{StockUi, UiHost};
pub use menilla_assets::ui::gpu::{
    source_models, InstalledUiPaint, RenderData, UiPaintFrame, UiPaintPublisher, WowUiNode,
};
use menilla_assets::ui::{
    RetainedTextureView, CHARACTER_PREVIEW_TEXTURE, GLUE_SCENE_TEXTURE, INSPECT_PREVIEW_TEXTURE,
};
use myth::renderer::graph::core::{GraphBlackboard, RenderGraph, TextureNodeId};
impl<H: UiHost> StockUi<H> {
    pub fn world_font_texture(&mut self, engine: &myth::prelude::Engine) -> Option<wgpu::Texture> {
        Some(self.render.world_font_texture(engine.renderer.device()?))
    }

    /// The native cursor is an output-owned overlay, appended to the source
    /// publication. None explicitly clears its owner.
    pub fn set_host_pointer_draw(&mut self, draw: Option<super::Draw>) {
        self.host_pointer = draw;
    }
    pub fn set_display_gamma(&mut self, gamma: f32) {
        self.paint.set_display_gamma(gamma);
    }
    /// The source ModelFFX scene paints at its own ARTWORK callback in the
    /// original draw list, below its children and later strata.
    pub fn set_glue_scene_view(&mut self, view: Option<RetainedTextureView>) {
        self.paint.set_view(GLUE_SCENE_TEXTURE, view);
    }
    pub fn set_player_portrait(&mut self, view: wgpu::TextureView) {
        self.render.set_player_portrait(view);
    }
    pub fn set_target_portrait(&mut self, view: wgpu::TextureView) {
        self.render.set_target_portrait(view);
    }
    pub fn set_character_preview(&mut self, view: wgpu::TextureView) {
        self.render.set_character_preview(view);
        self.rebuild();
    }
    pub fn set_character_retained_preview(&mut self, view: Option<RetainedTextureView>) {
        self.paint.set_view(CHARACTER_PREVIEW_TEXTURE, view);
    }
    pub fn set_inspect_preview(&mut self, view: Option<RetainedTextureView>) {
        self.paint.set_view(INSPECT_PREVIEW_TEXTURE, view);
    }
    pub fn set_service_preview(
        &mut self,
        pane: menilla_assets::ui::ServicePreview,
        view: Option<RetainedTextureView>,
    ) {
        self.paint.set_view(pane.texture(), view);
    }
    pub fn character_pane_size(&self, handle: benilla_ui::widget::FrameHandle) -> Option<[u32; 2]> {
        if let Some(size) = self.character_pane_sizes.get(&handle) {
            return Some(*size);
        }
        // A newly opened pane has no previous paint. Its layout was resolved in the
        // interaction step, so it can publish its model in this frame's artwork pass.
        let rect = self.script.extract().into_iter().find_map(|quad| {
            matches!(quad.content, benilla_ui::script::QuadContent::ModelPane {
                handle: h, character: true, ..
            } if h == handle).then_some(quad.rect).flatten()
        })?;
        let seam = self.size.1 as f32 / 768.;
        Self::pane_target_size(rect.width() * seam * self.source_screen().stretch, rect.height() * seam)
    }
    pub(super) fn pane_target_size(width: f32, height: f32) -> Option<[u32; 2]> {
        if width <= 0. || height <= 0. {
            return None;
        }
        let scale = (4096. / width.max(height)).min(1.);
        Some([width, height].map(|n| (n * scale).round().max(1.) as u32))
    }
    pub fn dressup_texture(&self, handle: benilla_ui::widget::FrameHandle) -> Option<usize> {
        let slot = self.dressup_panes.iter().position(|&h| h == Some(handle))?;
        Some(menilla_assets::ui::DRESSUP_TEXTURE_BASE + slot)
    }
    pub fn set_dressup_preview(
        &mut self,
        handle: benilla_ui::widget::FrameHandle,
        view: Option<RetainedTextureView>,
    ) {
        let slot = self.dressup_panes.iter().position(|&h| h == Some(handle));
        let slot = match (slot, view.is_some()) {
            (Some(slot), true) => slot,
            (Some(slot), false) => {
                self.dressup_panes[slot] = None;
                slot
            }
            (None, false) => return,
            (None, true) => {
                let slot = self.dressup_panes.iter().position(Option::is_none)
                    .unwrap_or(self.dressup_panes.len());
                if slot == self.dressup_panes.len() {
                    self.dressup_panes.push(Some(handle));
                } else {
                    self.dressup_panes[slot] = Some(handle);
                }
                slot
            }
        };
        self.paint.set_view(menilla_assets::ui::DRESSUP_TEXTURE_BASE + slot, view);
    }
    pub fn wire<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        gamma_source: Option<TextureNodeId>,
    ) -> GraphBlackboard {
        self.publish_for_render(&[]).wire(graph, bb, gamma_source)
    }
    /// Solid screen-space overlays over the existing stock UI publication.
    pub fn wire_with_solid_overlay<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        gamma_source: Option<TextureNodeId>,
        overlay: &[super::Draw],
    ) -> GraphBlackboard {
        self.publish_for_render(overlay)
            .wire(graph, bb, gamma_source)
    }
    pub fn wire_composite<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        gamma_source: Option<TextureNodeId>,
    ) -> GraphBlackboard {
        self.publish_for_render(&[])
            .wire_composite(graph, bb, gamma_source)
    }
    /// Seal the current paint and upload lists before graph construction. The
    /// result owns its inputs and can be delivered in order to the UI renderer.
    pub fn capture_paint(&mut self, overlay: &[super::Draw]) -> UiPaintFrame {
        let overlay_texture = (!overlay.is_empty()).then(|| {
            *self
                .texture_ids
                .entry("menilla:host-solid".into())
                .or_insert_with(|| {
                    let index = self.textures.len();
                    self.textures.push(super::TexturePixels {
                        wrap: false,
                        width: 1,
                        height: 1,
                        rgba: vec![255; 4],
                    });
                    index
                })
        });
        let mask = self.minimap_mask_texture();
        let (_, uploads) = self.font_atlas.take_uploads();
        let mut paint = self.paint.capture(
            &self.draws,
            &self.minimap_draws,
            &self.textures,
            mask,
            uploads,
        );
        if let Some(pointer) = self.host_pointer.clone() {
            paint.set_pointer(pointer);
        }
        if let Some(texture) = overlay_texture {
            paint.append_overlay(overlay, texture);
        }
        paint
    }

    /// Identifies this UI instance across asynchronous paint receipts.
    pub fn paint_epoch(&self) -> std::sync::Arc<()> {
        self.paint.epoch()
    }

    /// Return the install receipt from the renderer consuming this UI's paint.
    pub fn acknowledge_paint(&mut self, installed: InstalledUiPaint) {
        self.paint.acknowledge(installed);
    }

    pub fn publish_for_render(&mut self, overlay: &[super::Draw]) -> &mut RenderData {
        let paint = self.capture_paint(overlay);
        let installed = self.render.install_paint(paint);
        self.acknowledge_paint(installed);
        &mut self.render
    }
}
