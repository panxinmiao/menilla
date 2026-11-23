//! Warm the initial terrain's authored arrays using the same cache as drawing.

use myth::{
    assets::AssetServer,
    renderer::graph::core::{ExecuteContext, PassNode, RenderGraph},
    resources::TextureHandle,
};
use std::collections::VecDeque;

#[derive(Default)]
pub(crate) struct TerrainTexturePrewarm {
    pending: VecDeque<[TextureHandle; 3]>,
}

/// The upload queue borrowed by a loading backdrop. The world can prepare
/// this contribution without admitting its partially loaded view.
pub struct InitialTerrainUploads<'a> {
    pub(crate) prewarm: &'a mut TerrainTexturePrewarm,
    pub(crate) assets: AssetServer,
}

impl<'a> InitialTerrainUploads<'a> {
    pub fn wire(self, graph: &mut RenderGraph<'a>) {
        self.prewarm.wire(graph, &self.assets);
    }
}

impl TerrainTexturePrewarm {
    pub fn enqueue(&mut self, textures: [TextureHandle; 3]) {
        self.pending.push_back(textures);
    }

    pub fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn wire<'a>(&'a mut self, graph: &mut RenderGraph<'a>, assets: &AssetServer) {
        let Some(&textures) = self.pending.front() else {
            return;
        };
        // An absent handle may belong to a retired tile. Ordinary drawing
        // remains responsible for any texture that fails to warm.
        let nodes = textures.map(|texture| {
            graph
                .import_texture_asset("source terrain prewarm", assets, texture)
                .map(|read| read.node())
        });
        graph.add_pass("Warm initial terrain textures", |builder| {
            builder.mark_side_effect();
            for node in nodes.iter().flatten() {
                builder.read_texture(*node);
            }
            (WarmTile(&mut self.pending), ())
        });
    }
}

struct WarmTile<'a>(&'a mut VecDeque<[TextureHandle; 3]>);

impl PassNode<'_> for WarmTile<'_> {
    fn execute(&self, _: &ExecuteContext, _: &mut wgpu::CommandEncoder) {}

    fn after_submit(&mut self) {
        // Advance one tile only after its attempt reaches the graphics queue.
        // A failed optional import can still be resolved by its first draw.
        self.0.pop_front();
    }
}
