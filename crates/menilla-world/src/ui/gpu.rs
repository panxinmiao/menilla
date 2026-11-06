//! Viewer host publication into the shared Menilla UI renderer.
use super::{StockUi, UiHost};
pub use menilla_assets::ui::gpu::{source_models, RenderData, WowUiNode};
use myth::renderer::graph::core::{GraphBlackboard, RenderGraph, TextureNodeId};
impl<H: UiHost> StockUi<H> {
    /// The source ModelFFX scene paints at its own ARTWORK callback in the
    /// original draw list, below its children and later strata.
    pub fn set_glue_scene_view(&mut self, view: Option<wgpu::TextureView>) {
        self.render.set_glue_scene_view(view);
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
    pub fn wire<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        gamma_source: Option<TextureNodeId>,
    ) -> GraphBlackboard {
        self.publish_render_frame();
        self.render.wire(graph, bb, gamma_source)
    }
    pub fn wire_composite<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        gamma_source: Option<TextureNodeId>,
    ) -> GraphBlackboard {
        self.publish_render_frame();
        self.render.wire_composite(graph, bb, gamma_source)
    }
    fn publish_render_frame(&mut self) {
        let mask = self.minimap_mask_texture();
        let (_, uploads) = self.font_atlas.take_uploads();
        self.render.publish_frame(
            &self.draws,
            &self.minimap_draws,
            &self.textures,
            mask,
            uploads,
        );
    }
}
