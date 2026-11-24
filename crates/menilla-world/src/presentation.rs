//! Presentation boundary for a scene whose writers all use authored gamma.
//!
//! Models, terrain and transparent blending retain WoW's gamma arithmetic in
//! Rgba16Float. Decode once after those draws, before the presentation target's
//! hardware sRGB encode. This is the plain world presentation lane; source FFX
//! glow/weather/underwater composition has its own migration boundary.
use myth::{
    prelude::*,
    renderer::{
        graph::{
            core::{
                GraphBlackboard, HookStage, RenderGraph, RenderPassBuilder, RenderTargetOps,
                TemplateFullscreenPass, TextureDesc,
            },
            FrameComposer,
        },
        RenderPath, Renderer, HDR_TEXTURE_FORMAT,
    },
    resources::ToneMappingMode,
};

const SHADER: &str = r#"
struct VertexOutput { @builtin(position) position: vec4<f32> };
@group(0) @binding(0) var gamma_scene: texture_2d<f32>;
@vertex fn vs_main(@builtin(vertex_index) index:u32)->VertexOutput {
    let p = array<vec2<f32>,3>(vec2<f32>(-1.,-1.),vec2<f32>(3.,-1.),vec2<f32>(-1.,3.));
    var out:VertexOutput; out.position=vec4<f32>(p[index],0.,1.); return out;
}
@fragment fn fs_main(input:VertexOutput)->@location(0) vec4<f32> {
    let sample = textureLoad(gamma_scene,vec2<i32>(input.position.xy),0);
    let gamma = clamp(sample.rgb,vec3<f32>(0.),vec3<f32>(1.));
    let lo = gamma / 12.92;
    let hi = pow((gamma+vec3<f32>(0.055))/1.055,vec3<f32>(2.4));
    return vec4<f32>(select(hi,lo,gamma<=vec3<f32>(0.04045)),sample.a);
}
"#;

#[derive(Default)]
pub struct SourceGammaPresentation {
    pass: Option<TemplateFullscreenPass>,
}

impl SourceGammaPresentation {
    /// Prepare one reusable decode pass for the owning world or offscreen view.
    pub fn prepare(&mut self, renderer: &mut Renderer) {
        if self.pass.is_none() {
            let mut settings = renderer.settings().clone();
            settings.path = RenderPath::HighFidelity;
            renderer.update_settings(settings);
            self.pass = Some(
                RenderPassBuilder::fullscreen("Menilla source gamma decode")
                    .inline_shader_template("menilla/source_gamma_decode", SHADER)
                    .bind_texture_2d(0, 0, wgpu::ShaderStages::FRAGMENT, true)
                    .color_target(wgpu::ColorTargetState {
                        format: HDR_TEXTURE_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })
                    .build(renderer),
            );
        }
    }

    /// Source materials already contain authored lighting and gamma arithmetic.
    /// Keep the display transform neutral after their one explicit decode.
    pub fn configure_tone_mapping(scene: &mut Scene) {
        scene.tone_mapping.set_mode(ToneMappingMode::Linear);
        scene.tone_mapping.set_exposure(1.);
        scene.tone_mapping.set_gamma(1.);
        scene.tone_mapping.set_contrast(1.);
        scene.tone_mapping.set_saturation(1.);
        scene.tone_mapping.set_film_grain(0.);
        scene.tone_mapping.set_chromatic_aberration(0.);
        scene.tone_mapping.set_vignette_intensity(0.);
        scene.tone_mapping.set_lut_texture(None);
    }

    /// Decode after the source scene's gamma-domain draws/composites, before
    /// ordinary linear postprocessing and the target's hardware sRGB encode.
    pub fn wire<'a>(
        &'a self,
        graph: &mut RenderGraph<'a>,
        blackboard: GraphBlackboard,
    ) -> GraphBlackboard {
        let pass = self
            .pass
            .as_ref()
            .expect("prepare source gamma presentation");
        let Some(input) = blackboard.scene_color else {
            return blackboard;
        };
        let desc = graph.texture_desc(input);
        assert_eq!(
            desc.format, HDR_TEXTURE_FORMAT,
            "source gamma needs an HDR intermediate"
        );
        assert_eq!(
            desc.sample_count, 1,
            "resolve the source scene before gamma decode"
        );
        let output = graph.add_pass("Menilla authored gamma decode", |builder| {
            builder.read_texture(input);
            let output = builder.create_texture(
                "Menilla linear presentation",
                TextureDesc::new_2d(
                    desc.size.width,
                    desc.size.height,
                    HDR_TEXTURE_FORMAT,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                ),
            );
            let node = pass.build_node(
                builder,
                "Menilla authored gamma decode",
                output,
                RenderTargetOps::DontCare,
                Some("Menilla gamma source"),
                |bindings| {
                    bindings.bind_texture(0, 0, input);
                },
            );
            (node, output)
        });
        GraphBlackboard {
            scene_color: Some(output),
            ..blackboard
        }
    }

    /// Append UI to the returned composer, after the world's one decode.
    /// The owner is retained across frames; logical texture IDs are not.
    pub fn compose<'a>(&'a mut self, engine: &'a mut Engine) -> Option<FrameComposer<'a>> {
        self.prepare(&mut engine.renderer);
        if let Some(scene) = engine.scene_manager.active_scene_mut() {
            Self::configure_scene(scene);
        }
        Some(
            engine
                .compose_frame()?
                .add_custom_pass(HookStage::BeforePostProcess, move |graph, blackboard| {
                    self.wire(graph, blackboard)
                }),
        )
    }

    pub fn configure_scene(scene: &mut Scene) {
        Self::configure_tone_mapping(scene);
        scene.bloom.set_enabled(false);
        scene.ssao.set_enabled(false);
        scene.ssgi.set_enabled(false);
        scene.ssr.set_enabled(false);
        scene.ssss.set_enabled(false);
    }
}

/// Put an existing linear background/fog input into the source scene's domain.
/// Its one presentation decode restores the original linear value.
pub fn linear_to_source_gamma(color: Vec3) -> Vec3 {
    let encode = |v: f32| {
        let v = v.max(0.);
        if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }
    };
    Vec3::new(encode(color.x), encode(color.y), encode(color.z))
}

/// Source-lit offscreen actor views shared by applications.
pub mod preview;

/// Authored ModelFFX scene camera and light bindings.
pub mod glue;

/// Source world-text law, glyph layout and source font atlas consumer.
#[cfg(feature = "ui")]
pub mod combat_text;

/// Canonical network object presentation.
pub mod actors;
