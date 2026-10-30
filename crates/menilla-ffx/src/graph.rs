//! Myth RDG bridge for an already complete, authored-gamma source scene.
//!
//! This module does not reinterpret `GraphBlackboard::scene_color`: that slot
//! normally contains linear PBR. Its producer must supply the explicit domain
//! declaration below. Format checks cannot prove a shader's colour semantics.
use super::gpu::{FfxExit, PreparedFfx, SourceFfxGpu};
use super::state::{wave_lut_texels, FfxFrame, WAVE_LUT_EDGE};
use anyhow::{ensure, Result};
use myth::renderer::graph::core::{
    ExecuteContext, PassNode, PrepareContext, RenderGraph, TextureDesc, TextureNodeId,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneDomain {
    /// All visible writers (including terrain, sky, liquid and particles) use
    /// authored gamma arithmetic, with no per-draw decode or tone map.
    AuthoredGamma,
    LinearOrMixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneStage {
    /// Opaque, alpha-test, translucent and world effects are complete. UI has
    /// not been drawn. The producer owns this assertion, not the FFX consumer.
    CompleteWorldBeforeUi,
    IncompleteOrAfterUi,
}

/// A frame-local logical texture. Never retain this ID across render attempts.
pub struct SourceGammaScene {
    texture: TextureNodeId,
}

impl SourceGammaScene {
    pub fn checked(
        graph: &RenderGraph<'_>,
        texture: TextureNodeId,
        domain: SceneDomain,
        stage: SceneStage,
    ) -> Result<Self> {
        validate_scene(graph.texture_desc(texture), domain, stage)?;
        Ok(Self { texture })
    }
}

fn validate_scene(desc: TextureDesc, domain: SceneDomain, stage: SceneStage) -> Result<()> {
    ensure!(
        domain == SceneDomain::AuthoredGamma,
        "source FFX refuses linear/mixed scene colour"
    );
    ensure!(
        stage == SceneStage::CompleteWorldBeforeUi,
        "source FFX requires complete world effects before UI"
    );
    ensure!(
        desc.format == wgpu::TextureFormat::Rgba16Float,
        "source FFX requires unquantized gamma Rgba16Float, not the legacy Rgba8 FX surface"
    );
    ensure!(desc.sample_count == 1, "resolve MSAA before source FFX");
    ensure!(
        desc.dimension == wgpu::TextureDimension::D2
            && desc.size.depth_or_array_layers == 1
            && desc.mip_level_count == 1,
        "source FFX requires a full single-view 2D texture"
    );
    ensure!(
        desc.size.width > 0
            && desc.size.height > 0
            && desc.usage.contains(wgpu::TextureUsages::TEXTURE_BINDING),
        "invalid source FFX sampled extent/usage"
    );
    Ok(())
}

/// Retained per-view feature. The mutable frame borrow permits one node per
/// owner per attempt, keeping bindings and quarter targets stable through
/// execute. Separate world/booth/preview views need separate owners.
pub struct SourceFfxGraph {
    exit: FfxExit,
    output_format: wgpu::TextureFormat,
    gpu: Option<SourceFfxGpu>,
    prepared: Option<PreparedFfx>,
    lut_submitted: bool,
    submitted_frames: u64,
}

impl SourceFfxGraph {
    pub fn new(exit: FfxExit, output_format: wgpu::TextureFormat) -> Result<Self> {
        ensure!(
            matches!(
                output_format,
                wgpu::TextureFormat::Rgba8Unorm
                    | wgpu::TextureFormat::Rgba16Float
                    | wgpu::TextureFormat::Rgba32Float
                    | wgpu::TextureFormat::Rgba8UnormSrgb
                    | wgpu::TextureFormat::Bgra8UnormSrgb
            ),
            "unsupported source FFX graph output format"
        );
        ensure!(
            exit != FfxExit::GammaPremultiplied || output_format == wgpu::TextureFormat::Rgba8Unorm,
            "source UI ground must use Rgba8Unorm gamma-byte writes, without hardware sRGB encoding"
        );
        ensure!(
            exit != FfxExit::LinearDecoded || output_format != wgpu::TextureFormat::Rgba8Unorm,
            "linear decoded output needs float storage or an sRGB presentation view"
        );
        Ok(Self {
            exit,
            output_format,
            gpu: None,
            prepared: None,
            lut_submitted: false,
            submitted_frames: 0,
        })
    }

    pub fn gamma_ui_ground() -> Self {
        Self::new(FfxExit::GammaPremultiplied, wgpu::TextureFormat::Rgba8Unorm).unwrap()
    }

    pub fn submitted_frames(&self) -> u64 {
        self.submitted_frames
    }

    /// Produce a graph-owned, sampleable output. For gamma UI ground, pass the
    /// resulting ID directly to WowUi::wire's gamma_source. If there are no UI
    /// draws, the caller still needs a final decode/presentation consumer.
    pub fn wire<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        source: SourceGammaScene,
        frame: FfxFrame,
    ) -> TextureNodeId {
        let input = graph.texture_desc(source.texture);
        let output = TextureDesc::new_2d(
            input.size.width,
            input.size.height,
            self.output_format,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        graph.add_pass("Source FFX before UI", |b| {
            b.read_texture(source.texture);
            let target = b.create_texture("Source FFX output", output);
            (
                FfxNode {
                    feature: self,
                    source: source.texture,
                    target,
                    size: [input.size.width, input.size.height],
                    frame,
                },
                target,
            )
        })
    }

    /// Terminal use from AfterPostProcess. This replaces the presentation
    /// target rather than letting built-in bloom/tonemapping run after FFX.
    /// The source must come from a separately proven source-gamma producer;
    /// this method never derives it from the already post-processed blackboard.
    pub fn wire_into<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        source: SourceGammaScene,
        destination: TextureNodeId,
        frame: FfxFrame,
    ) -> Result<TextureNodeId> {
        let input = graph.texture_desc(source.texture);
        let output = graph.texture_desc(destination);
        ensure!(
            source.texture != destination,
            "FFX source and destination must differ"
        );
        ensure!(
            output.format == self.output_format
                && output.sample_count == 1
                && output.size == input.size
                && output
                    .usage
                    .contains(wgpu::TextureUsages::RENDER_ATTACHMENT),
            "FFX destination format, extent, samples or usage mismatch"
        );
        Ok(graph.add_pass("Source FFX final presentation", |b| {
            b.read_texture(source.texture);
            // This pass clears and replaces every pixel. A read-modify-write
            // would retain the superseded tonemap/present branch in DPE.
            let target = b.replace_texture(destination, "Source FFX final output");
            (
                FfxNode {
                    feature: self,
                    source: source.texture,
                    target,
                    size: [input.size.width, input.size.height],
                    frame,
                },
                target,
            )
        }))
    }
}

// Arena-owned nodes contain no owned GPU objects, Vecs or other Drop values.
struct FfxNode<'a> {
    feature: &'a mut SourceFfxGraph,
    source: TextureNodeId,
    target: TextureNodeId,
    size: [u32; 2],
    frame: FfxFrame,
}

impl<'a> PassNode<'a> for FfxNode<'a> {
    fn prepare(&mut self, ctx: &mut PrepareContext<'a>) {
        let gpu = self.feature.gpu.get_or_insert_with(|| {
            SourceFfxGpu::new_uninitialized(
                ctx.device,
                self.feature.output_format,
                self.feature.exit,
            )
        });
        if !self.feature.lut_submitted {
            ctx.queue_writes.write_texture(
                gpu.wave_texture().as_image_copy(),
                &wave_lut_texels(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(WAVE_LUT_EDGE * 2),
                    rows_per_image: Some(WAVE_LUT_EDGE),
                },
                gpu.wave_texture().size(),
            );
        }
        self.feature.prepared = Some(
            gpu.prepare_encode(
                ctx.device,
                ctx.views.get_texture_view(self.source),
                self.size,
                self.frame,
                None,
            )
            .expect("validated FFX graph dimensions"),
        );
    }

    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
        self.feature.gpu.as_ref().expect("prepared FFX GPU").record(
            self.feature
                .prepared
                .as_ref()
                .expect("prepared FFX bindings"),
            encoder,
            ctx.get_texture_view(self.target),
        );
    }

    fn after_submit(&mut self) {
        self.feature.lut_submitted = true;
        self.feature.submitted_frames += 1;
        self.feature.prepared = None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn desc() -> TextureDesc {
        TextureDesc::new_2d(
            37,
            25,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::TEXTURE_BINDING,
        )
    }
    #[test]
    fn refuses_mixed_linear_or_legacy_quantized_source() {
        assert!(validate_scene(
            desc(),
            SceneDomain::LinearOrMixed,
            SceneStage::CompleteWorldBeforeUi
        )
        .is_err());
        let mut d = desc();
        d.format = wgpu::TextureFormat::Rgba8Unorm;
        assert!(validate_scene(
            d,
            SceneDomain::AuthoredGamma,
            SceneStage::CompleteWorldBeforeUi
        )
        .is_err());
    }
    #[test]
    fn refuses_unresolved_and_wrong_stage() {
        let mut d = desc();
        d.sample_count = 4;
        assert!(validate_scene(
            d,
            SceneDomain::AuthoredGamma,
            SceneStage::CompleteWorldBeforeUi
        )
        .is_err());
        assert!(validate_scene(
            desc(),
            SceneDomain::AuthoredGamma,
            SceneStage::IncompleteOrAfterUi
        )
        .is_err());
        assert!(validate_scene(
            desc(),
            SceneDomain::AuthoredGamma,
            SceneStage::CompleteWorldBeforeUi
        )
        .is_ok());
    }
    #[test]
    fn gamma_exit_requires_source_byte_target() {
        assert!(SourceFfxGraph::new(
            FfxExit::GammaPremultiplied,
            wgpu::TextureFormat::Rgba8UnormSrgb
        )
        .is_err());
        assert!(
            SourceFfxGraph::new(FfxExit::GammaPremultiplied, wgpu::TextureFormat::Rgba8Unorm)
                .is_ok()
        );
        assert!(
            SourceFfxGraph::new(FfxExit::LinearDecoded, wgpu::TextureFormat::Bgra8UnormSrgb)
                .is_ok()
        );
    }
}
