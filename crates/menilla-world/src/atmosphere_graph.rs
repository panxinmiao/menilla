//! Source world passes shared by live and detached renderer composition.
use super::{
    DECODE, FOAM_RUNG, FOOTPRINT_RUNG, FfxFrame, FxPaint, GammaGround, RETICLE_RUNG, RING_RUNG,
    SHADOW_RUNG, SourceFfxGraph, WowEffectPass,
};
use menilla_assets::{static_gx::StaticGxPass, world_text::WorldTextDraw};
use myth::{
    assets::AssetServer,
    renderer::{
        ExtractedView, HDR_TEXTURE_FORMAT, OpaqueDrawReplacementCohort, Renderer,
        graph::{
            FrameComposer,
            core::{
                GraphBlackboard, HookDepthRequirement, HookStage, RenderGraph, RenderPassBuilder,
                RenderTargetOps, TemplateFullscreenPass, TextureDesc, TextureNodeId,
            },
        },
    },
};
use std::{cell::Cell, rc::Rc};

const TRANSPARENT_EFFECTS: [(i32, &str); 6] = [
    (-57_000, "far"),
    (RING_RUNG, "selection ring"),
    (SHADOW_RUNG, "blob shadow"),
    (FOOTPRINT_RUNG, "footprint"),
    (RETICLE_RUNG, "ground reticle"),
    (FOAM_RUNG, "water foam"),
];
const POST_EFFECTS: [&str; 6] = ["near", "rain", "snow", "mist", "drift", "glare"];

pub(super) struct WorldEffects<T> {
    pub transparent: [T; TRANSPARENT_EFFECTS.len()],
    pub post: [T; POST_EFFECTS.len()],
}

impl<T> WorldEffects<T> {
    pub(super) fn map<U>(self, mut f: impl FnMut(T) -> U) -> WorldEffects<U> {
        WorldEffects {
            transparent: self.transparent.map(&mut f),
            post: self.post.map(f),
        }
    }
}

pub(super) struct EffectDraw<'a> {
    pub pass: &'a mut WowEffectPass,
    pub paint: Option<FxPaint>,
}

impl<'a> EffectDraw<'a> {
    fn wire(
        self,
        graph: &mut RenderGraph<'a>,
        color: TextureNodeId,
        depth: Option<TextureNodeId>,
        label: &str,
    ) -> (TextureNodeId, Option<TextureNodeId>) {
        let result = match self.paint {
            Some(paint) => self
                .pass
                .wire_published_gamma_hdr(paint, graph, color, depth),
            None => self.pass.wire_gamma_hdr_with_depth(graph, color, depth),
        };
        result.unwrap_or_else(|error| panic!("source {label} FX graph: {error:#}"))
    }
}

pub(super) fn build_decode(renderer: &mut Renderer) -> TemplateFullscreenPass {
    RenderPassBuilder::fullscreen("Menilla final source decode")
        .inline_shader_template("menilla/environment_decode", DECODE)
        .bind_texture_2d(0, 0, wgpu::ShaderStages::FRAGMENT, true)
        .color_target(wgpu::ColorTargetState {
            format: HDR_TEXTURE_FORMAT,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })
        .build(renderer)
}

pub(super) trait WorldComposer<'a>: Sized {
    fn custom_pass(
        self,
        stage: HookStage,
        hook: impl FnOnce(&mut RenderGraph<'a>, GraphBlackboard) -> GraphBlackboard + 'a,
    ) -> Self;

    fn replace_opaque(
        self,
        cohort: OpaqueDrawReplacementCohort,
        hook: impl FnOnce(&mut RenderGraph<'a>, GraphBlackboard) -> GraphBlackboard + 'a,
    ) -> Self;
}

macro_rules! impl_world_composer {
    ($composer:ident) => {
        impl<'a> WorldComposer<'a> for $composer<'a> {
            fn custom_pass(
                self,
                stage: HookStage,
                hook: impl FnOnce(&mut RenderGraph<'a>, GraphBlackboard) -> GraphBlackboard + 'a,
            ) -> Self {
                self.add_custom_pass(stage, hook)
            }

            fn replace_opaque(
                self,
                cohort: OpaqueDrawReplacementCohort,
                hook: impl FnOnce(&mut RenderGraph<'a>, GraphBlackboard) -> GraphBlackboard + 'a,
            ) -> Self {
                self.with_opaque_draw_replacement(cohort)
                    .add_custom_pass_with_depth(
                        HookStage::BeforeOpaque,
                        HookDepthRequirement::OpaqueDepthAttachment,
                        hook,
                    )
            }
        }
    };
}
impl_world_composer!(FrameComposer);
impl_world_composer!(ExtractedView);

pub(super) fn wire_world<'a, C: WorldComposer<'a>>(
    mut composer: C,
    effects: WorldEffects<Option<EffectDraw<'a>>>,
    ffx: &'a mut SourceFfxGraph,
    frame: FfxFrame,
    decode: &'a TemplateFullscreenPass,
    world_labels: [Option<WorldTextDraw<'a>>; 2],
) -> (C, GammaGround) {
    let gamma = Rc::new(Cell::new(None));
    let output = gamma.clone();
    let [far, ring, shadows, footprints, reticle, foam] = effects.transparent;
    let wire = |composer: C, pass: EffectDraw<'a>, (rung, label): (i32, &'static str)| {
        composer.custom_pass(HookStage::AfterTransparentDepth(rung), move |graph, bb| {
            let Some(color) = bb.scene_color else {
                return bb;
            };
            let (color, depth) = pass.wire(graph, color, bb.scene_depth, label);
            GraphBlackboard {
                scene_color: Some(color),
                scene_depth: depth,
                ..bb
            }
        })
    };
    if let Some(far) = far {
        composer = wire(composer, far, TRANSPARENT_EFFECTS[0]);
    }
    // Register the final hook at the same point in the live hook sequence.
    composer = composer.custom_pass(HookStage::BeforePostProcess, move |graph, bb| {
        wire_complete_world(
            graph,
            bb,
            effects.post,
            ffx,
            frame,
            decode,
            Some(output),
            world_labels,
        )
    });
    for (pass, stage) in [ring, shadows, footprints, reticle, foam]
        .into_iter()
        .zip(TRANSPARENT_EFFECTS.into_iter().skip(1))
    {
        if let Some(pass) = pass {
            composer = wire(composer, pass, stage);
        }
    }
    (composer, gamma)
}

/// A live source retains the optional resident warming hook. A detached
/// projection admits only the textures sealed by its extracted draws.
pub(super) fn wire_static_gx<'a, C: WorldComposer<'a>>(
    composer: C,
    retained: &'a mut StaticGxPass,
    cohort: Option<OpaqueDrawReplacementCohort>,
    assets: Option<AssetServer>,
) -> C {
    if let Some(cohort) = cohort {
        let ticket = cohort.id();
        return composer.replace_opaque(cohort, move |graph, bb| match &assets {
            Some(assets) => retained.wire(graph, bb, assets, ticket),
            None => retained.wire_extracted(graph, bb, ticket),
        });
    }
    if let Some(assets) = assets {
        let status = retained.resident_prewarm_status();
        if status.requested && !status.completed {
            return composer.custom_pass(HookStage::BeforeOpaque, move |graph, bb| {
                retained.wire_prewarm(graph, bb, &assets)
            });
        }
    }
    composer
}

#[allow(clippy::too_many_arguments)]
pub(super) fn wire_complete_world<'a>(
    graph: &mut RenderGraph<'a>,
    bb: GraphBlackboard,
    effects: [Option<EffectDraw<'a>>; POST_EFFECTS.len()],
    ffx: &'a mut SourceFfxGraph,
    frame: FfxFrame,
    decode: &'a TemplateFullscreenPass,
    output: Option<GammaGround>,
    world_labels: [Option<WorldTextDraw<'a>>; 2],
) -> GraphBlackboard {
    let Some(mut color) = bb.scene_color else {
        return bb;
    };
    let mut depth = bb.scene_depth;
    for (pass, label) in effects.into_iter().zip(POST_EFFECTS) {
        if let Some(pass) = pass {
            (color, depth) = pass.wire(graph, color, depth, label);
        }
    }
    for label in world_labels.into_iter().flatten() {
        let labels = label.wire(
            graph,
            GraphBlackboard {
                scene_color: Some(color),
                scene_depth: depth,
                ..bb
            },
        );
        color = labels.scene_color.expect("world label color retained");
    }
    let source = super::SourceGammaScene::checked(
        graph,
        color,
        super::SceneDomain::AuthoredGamma,
        super::SceneStage::CompleteWorldBeforeUi,
    )
    .expect("source world domain");
    let gamma_texture = ffx.wire(graph, source, frame);
    if let Some(output) = output {
        output.set(Some(gamma_texture));
    }
    // Stock UI uses the explicit gamma ground. Views without UI still use
    // a decoded linear scene for the engine's presentation pass.
    let desc = graph.texture_desc(gamma_texture);
    let linear = graph.add_pass("Menilla source linear output", |b| {
        b.read_texture(gamma_texture);
        let target = b.create_texture(
            "Menilla decoded source world",
            TextureDesc::new_2d(
                desc.size.width,
                desc.size.height,
                HDR_TEXTURE_FORMAT,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            ),
        );
        let node = decode.build_node(
            b,
            "Menilla source linear output",
            target,
            RenderTargetOps::DontCare,
            Some("Menilla authored gamma FFX"),
            |bindings| {
                bindings.bind_texture(0, 0, gamma_texture);
            },
        );
        (node, target)
    });
    GraphBlackboard {
        scene_color: Some(linear),
        scene_depth: depth,
        ..bb
    }
}
