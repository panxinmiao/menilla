//! Independent source-light model views, extracted from frozen source_preview,
//! unit_portrait and character_preview without WowPackage or gameplay state.
use anyhow::{Context, Result};
use menilla_assets::{
    material_animation::ModelAnimationKind,
    model_lighting::{pack_model_core_rows, prop_probe_coeffs, ModelLightHeader},
    source_light_gpu::SourceLightPublisher,
    surface_material::WowSurfaceMaterial,
    PublishedModel, SharedSceneClock,
};
use menilla_world::environment::ffx::{
    self,
    graph::{SceneDomain, SceneStage, SourceFfxGraph, SourceGammaScene},
    FfxExit, FfxGlow, FfxInput, FfxSwitches, GlueFfx,
};
use myth::{
    prelude::*,
    renderer::{
        graph::core::{GraphBlackboard, HookStage},
        renderer::FrameTime,
        view::ViewInstance,
        Renderer,
    },
    resources::{AntiAliasingMode, Input},
};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewKind {
    UnitPortrait,
    CharacterPane,
}
#[derive(Clone, Copy, Default)]
pub struct PreviewContext {
    pub world_live: bool,
    pub zone_glow: Option<f32>,
    pub glue: GlueFfx,
    pub switches: FfxSwitches,
}
const PREVIEW_ASPECT: f32 = 832. / 640.;
const BODY_ASPECT: f32 = 512. / 640.;
pub const CHARACTER_U_MIN: f32 = (1. - BODY_ASPECT / PREVIEW_ASPECT) * 0.5;
pub const CHARACTER_U_MAX: f32 = 1. - CHARACTER_U_MIN;

pub struct ActorPreview {
    renderer: Renderer,
    scene: Scene,
    view: ViewInstance,
    camera: Camera,
    camera_world: Affine3A,
    camera_node: NodeHandle,
    root: NodeHandle,
    model: PublishedModel,
    kind: PreviewKind,
    clock: SharedSceneClock,
    seconds: f64,
    frame: u64,
    _lights: SourceLightPublisher,
    ffx: SourceFfxGraph,
    context: PreviewContext,
    authored_camera: bool,
}
impl ActorPreview {
    /// Reuse the actual actor prefab and textures. Source runtime creates private
    /// per-instance materials, bound to this view's own light publisher.
    pub fn load(
        engine: &Engine,
        model: &PublishedModel,
        portrait_camera: Option<benilla_formats::M2PortraitCamera>,
        kind: PreviewKind,
    ) -> Result<Self> {
        let (w, h) = if kind == PreviewKind::UnitPortrait {
            (128, 128)
        } else {
            (832, 640)
        };
        let mut renderer = engine
            .renderer
            .create_offscreen_view(w, h)
            .map_err(|e| anyhow::anyhow!("source preview target: {e}"))?;
        renderer.set_render_path(myth::renderer::RenderPath::HighFidelity);
        let mut scene = Scene::new();
        scene
            .background
            .set_mode(if kind == PreviewKind::UnitPortrait {
                BackgroundMode::color(0.004391443, 0.003501016, 0.003095975)
            } else {
                BackgroundMode::color_with_alpha(0., 0., 0., 0.)
            });
        let (mut camera, camera_world, authored_camera) = framing(model, portrait_camera, kind);
        camera.set_aa_mode(AntiAliasingMode::fxaa());
        camera.update_view_projection(&camera_world);
        let camera_node = scene.add_camera(camera.clone());
        scene.active_camera = Some(camera_node);
        let (_, rotation, position) = camera_world.to_scale_rotation_translation();
        scene.edit_node_transform(camera_node, |t| {
            t.rotation = rotation;
            t.position = position;
        });
        let mut lights = SourceLightPublisher::new();
        let (header, probe) = light_rows(kind);
        if let Some(probe) = probe {
            anyhow::ensure!(
                lights.replace_static_probe("character pane", probe) == Some(0),
                "preview probe must occupy source slot zero"
            );
        }
        lights.publish_frame(&header, Vec3::ZERO, &[])?;
        let prefab = engine
            .assets
            .prefabs
            .get(model.handle)
            .context("source actor prefab is not resident")?;
        let root = scene.instantiate(prefab.as_ref());
        let clock = SharedSceneClock::default();
        model.attach_runtime_with_lighting(
            &mut scene,
            &engine.assets,
            root,
            camera_node,
            clock.clone(),
            ModelAnimationKind::Unit,
            lights.bindings(),
        )?;
        if let Some(clip) = model
            .idle_sequence
            .and_then(|slot| model.clips.iter().find(|c| c.sequence == slot))
            .or_else(|| model.clips.iter().find(|c| c.anim_id == 0))
        {
            if let Some(mixer) = scene.animation_mixers.get_mut(root) {
                mixer.play(&clip.name);
            }
        }
        Ok(Self {
            renderer,
            scene,
            view: ViewInstance::new(),
            camera,
            camera_world,
            camera_node,
            root,
            model: model.clone(),
            kind,
            clock,
            seconds: 0.,
            frame: 0,
            _lights: lights,
            ffx: SourceFfxGraph::new(FfxExit::LinearDecoded, wgpu::TextureFormat::Rgba8UnormSrgb)?,
            context: Default::default(),
            authored_camera,
        })
    }
    pub fn set_context(&mut self, context: PreviewContext) {
        self.context = context;
    }
    pub fn ready(&self) -> bool {
        self.frame > 0
    }
    pub fn texture_view(&self) -> wgpu::TextureView {
        self.renderer
            .headless_texture()
            .expect("retained source preview target")
            .create_view(&wgpu::TextureViewDescriptor {
                format: Some(wgpu::TextureFormat::Rgba8Unorm),
                ..Default::default()
            })
    }
    pub fn render(&mut self, engine: &Engine, facing: f32, dt: f32) -> Result<()> {
        let dt = if self.kind == PreviewKind::UnitPortrait {
            0.
        } else {
            dt.clamp(0., 0.1)
        };
        self.seconds += dt as f64;
        self.clock.set(self.seconds);
        if self.kind == PreviewKind::CharacterPane {
            self.scene
                .edit_node(self.root)
                .set_rotation(Quat::from_rotation_y(facing));
        }
        self.scene.update(&Input::default(), dt.clamp(0., 0.1));
        // Source unit portraits use World; a character pane uses ShadeSel::Rig,
        // probe zero and fog off. Override view-owned words after material sampling.
        let mut nodes = vec![self.root];
        while let Some(node) = nodes.pop() {
            if let Some(n) = self.scene.node(node) {
                nodes.extend_from_slice(n.children());
            }
            let Some(mesh) = self.scene.mesh(node) else {
                continue;
            };
            let Some(material) = engine.assets.materials.get(mesh.material) else {
                continue;
            };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                continue;
            };
            surface.set_source_origin(Vec4::ZERO);
            surface.set_source_anchor(Vec4::ZERO);
            surface.set_source_tag(63);
            if self.kind == PreviewKind::CharacterPane {
                let mut sun = surface.sun_scale();
                sun.x = 2.;
                surface.set_sun_scale(sun);
                let mut clutter = surface.clutter_fade();
                clutter.z = ((clutter.z as u16 & !(7 << 4))
                    | ((benilla_formats::FogPolicy::Off as u16) << 4))
                    as f32;
                surface.set_clutter_fade(clutter);
                let mut modes = surface.modes();
                modes.x = clutter.z;
                surface.set_modes(modes);
            }
        }
        self.camera.update_view_projection(&self.camera_world);
        let publication = self.scene.publish_frame();
        let Some(composer) = self.renderer.begin_view(
            &publication,
            &mut self.view,
            &self.camera.sample(),
            &engine.assets,
            FrameTime {
                frame_count: self.frame,
                ..Default::default()
            },
        ) else {
            return Ok(());
        };
        let frame = ffx::frame(FfxInput {
            view: if self.kind == PreviewKind::UnitPortrait {
                FfxGlow::BOOTH
            } else {
                FfxGlow::UI_PANE
            },
            world_live: self.context.world_live,
            zone_glow: self.context.zone_glow,
            glue: self.context.glue,
            switches: self.context.switches,
            ghost: false,
            drunk_fraction: 0.,
            eye_liquid: None,
            elapsed_ms: 0,
            dither: false,
        });
        let source = Cell::new(None);
        let source = &source;
        let ffx = &mut self.ffx;
        composer
            .add_custom_pass(HookStage::BeforePostProcess, move |_, bb| {
                source.set(bb.scene_color);
                bb
            })
            .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                let source = SourceGammaScene::checked(
                    graph,
                    source.take().expect("source preview HDR"),
                    SceneDomain::AuthoredGamma,
                    SceneStage::CompleteWorldBeforeUi,
                )
                .expect("source-only preview domain");
                let surface_out = ffx
                    .wire_into(graph, source, bb.surface_out, frame)
                    .expect("source preview output");
                GraphBlackboard { surface_out, ..bb }
            })
            .render();
        self.frame += 1;
        Ok(())
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"model":self.model.path,"kind":format!("{:?}",self.kind),"authored_camera":self.authored_camera,"frames":self.frame,"source_light_domain":"independent","camera_node":format!("{:?}",self.camera_node)})
    }
}
fn framing(
    model: &PublishedModel,
    portrait: Option<benilla_formats::M2PortraitCamera>,
    kind: PreviewKind,
) -> (Camera, Affine3A, bool) {
    if kind == PreviewKind::UnitPortrait {
        if let Some(c) = portrait {
            let eye = menilla_assets::wow_to_myth(c.position);
            let target = menilla_assets::wow_to_myth(c.target);
            let up = Quat::from_axis_angle((target - eye).normalize(), c.roll) * Vec3::Y;
            let world = Affine3A::from_mat4(Mat4::look_at_rh(eye, target, up).inverse());
            return (
                Camera::new_perspective(
                    (c.fov / std::f32::consts::SQRT_2).to_degrees(),
                    1.,
                    c.near_clip.max(0.001),
                ),
                world,
                true,
            );
        }
    }
    let min = model.bounds_min;
    let max = model.bounds_max;
    if kind == PreviewKind::UnitPortrait {
        let h = max.y.max(0.1);
        let eye = Vec3::new(0., h * 0.8, -h * 1.5);
        let target = Vec3::new(0., h * 0.7, 0.);
        return (
            Camera::new_perspective(30., 1., 0.02),
            Affine3A::from_mat4(Mat4::look_at_rh(eye, target, Vec3::Y).inverse()),
            false,
        );
    }
    // Frozen character_preview::frame_preview_points full-yaw body fit; measure
    // indexed source body vertices, never skeleton pivots or discarded geosets.
    let target = Vec3::new(0., (min.y + max.y) * 0.5, 0.);
    let vertical = 15f32.to_radians().tan() * 0.86;
    let horizontal = vertical * BODY_ASPECT;
    let mut distance = 0.1f32;
    let mut batch = 0;
    while let Some(mesh) = model.source_batch(batch) {
        for &index in &mesh.indices {
            let point = menilla_assets::wow_to_myth(mesh.positions[index as usize]);
            let radius = point.x.hypot(point.z);
            distance = distance
                .max(radius * (1. + horizontal.recip().powi(2)).sqrt())
                .max((point.y - target.y).abs() / vertical + radius)
                .max(0.06 + radius);
        }
        batch += 1;
    }
    let world = Affine3A::from_mat4(
        Mat4::look_at_rh(target - Vec3::Z * distance, target, Vec3::Y).inverse(),
    );
    (
        Camera::new_perspective(30., PREVIEW_ASPECT, 0.05),
        world,
        false,
    )
}
fn light_rows(
    kind: PreviewKind,
) -> (
    ModelLightHeader,
    Option<menilla_assets::model_lighting::Probe>,
) {
    let mut rows = [[0.; 4]; 21];
    let probe = if kind == PreviewKind::UnitPortrait {
        pack_model_core_rows(
            &mut rows,
            [0.58, 0.56, 0.54],
            [0.85, 0.82, 0.78],
            Vec3::new(0.25, -0.45, 0.85).normalize(),
        );
        rows[19][3] = 0.4;
        None
    } else {
        let ambient = [0.7; 3];
        pack_model_core_rows(&mut rows, ambient, [0.; 3], Vec3::NEG_Y);
        Some(prop_probe_coeffs(ambient, &[(Vec3::X, [0.8, 0.8, 0.64])]))
    };
    rows[3] = [0., 0., 0., 20.];
    rows[4] = [0.; 4];
    rows[5] = if kind == PreviewKind::CharacterPane {
        [0., 0., 0., 10000.]
    } else {
        [0., 10000., 0., 10000.]
    };
    (ModelLightHeader { rows }, probe)
}
