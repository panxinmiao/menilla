//! Independent source-light model views, extracted from frozen source_preview,
//! unit_portrait and character_preview without WowPackage or gameplay state.
use crate::environment::ffx::{
    self,
    graph::{SceneDomain, SceneStage, SourceFfxGraph, SourceGammaScene},
    FfxExit, FfxGlow, FfxInput, FfxSwitches, GlueFfx,
};
use anyhow::{bail, Result};
use menilla_assets::{
    material_animation::ModelAnimationKind,
    model_lighting::{pack_model_core_rows, prop_probe_coeffs, ModelLightHeader},
    retained_texture::{RetainedTexturePool, RetainedTextureView},
    source_light_gpu::SourceLightPublisher,
    surface_material::WowSurfaceMaterial,
    PublishedModel, SharedSceneClock,
};
#[cfg(not(target_arch = "wasm32"))]
use myth::renderer::pipeline::PipelineCompilationMode;
use myth::{
    assets::AssetServer,
    prelude::*,
    renderer::{
        graph::core::{GraphBlackboard, HookStage, RdgAttemptOutcome},
        renderer::FrameTime,
        view::ViewInstance,
        Renderer,
    },
    resources::{AntiAliasingMode, Input},
    scene::{CameraSample, SceneFrame},
};
use std::{cell::Cell, sync::Arc};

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
impl PreviewContext {
    pub fn with_cvars(mut self, cvar: impl Fn(&str) -> Option<String>) -> Self {
        let enabled = |name| cvar(name).and_then(|v| v.parse::<i32>().ok()).unwrap_or(1) != 0;
        self.switches = FfxSwitches {
            master: enabled("ffx"),
            glow: enabled("ffxGlow"),
            death: enabled("ffxDeath"),
        };
        self
    }
    pub fn from_scene(
        scene: &crate::runtime::scene_state::SourceSceneState,
        cvar: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let sample = scene.render_sample();
        Self {
            world_live: sample.is_some(),
            zone_glow: sample.map(|s| s.light.zone_glow),
            ..Default::default()
        }
        .with_cvars(cvar)
    }
}
/// Last completed CPU scene update. Render preparation does not replace it.
/// Callers compare update_serial before/after a frame to avoid counting a
/// retained portrait's old sample as fresh work. Callback classes are sampled
/// by Myth every 120 updates and exclude scheduler matrix refreshes.
#[cfg(feature = "scene-profile")]
pub fn scene_profile_snapshot(scene: &Scene, update_serial: u64) -> serde_json::Value {
    use myth::scene::SceneUpdateTimings;
    use serde_json::json;
    let Some(sample) = scene.latest_scene_update_timings() else {
        return json!({"scene_id":scene.id(),"update_serial":update_serial,"sections_ms":null,
            "behavior_classes_sampled":false,"callback_classes":[]});
    };
    let mut snapshot = json!({"scene_id":scene.id(),"update_serial":update_serial,
        "behavior_instances":sample.behavior_instances,
        "sections_ms":SceneUpdateTimings::SECTION_NAMES.into_iter().zip(sample.elapsed_ns)
            .map(|(name,ns)|(name,ns as f64 / 1_000_000.)).collect::<std::collections::BTreeMap<_,_>>(),
        "behavior_classes_sampled":sample.behavior_classes_sampled,
        "callback_classes":sample.behavior_classes.into_iter().filter(|c|c.calls!=0).map(|c|
            json!({"name":c.name,"calls":c.calls,"milliseconds":c.elapsed_ns as f64 / 1_000_000.})).collect::<Vec<_>>()});
    let skeletons = sample.skeletons;
    snapshot["skeletons"] = json!({
        "collect_dedup_ns":skeletons.collect_dedup_ns,"compute_ns":skeletons.compute_ns,
        "bindings_scanned":skeletons.bindings_scanned,"unique_skeletons":skeletons.unique_skeletons,
        "joints_checked":skeletons.joints_checked,"palettes_changed":skeletons.palettes_changed,
        "scope":"Two child CPU spans and work counters of this simulation update's skeletons section; render-only flushes do not replace them."
    });
    if sample.behavior_classes_sampled {
        snapshot["material_publication"] =
            menilla_assets::material_publication_profile_snapshot(scene);
        snapshot["visibility_publication"] =
            crate::interior::visibility_publication_profile_snapshot(scene);
    }
    snapshot
}

const PREVIEW_ASPECT: f32 = 832. / 640.;
const BODY_ASPECT: f32 = 512. / 640.;
pub const CHARACTER_U_MIN: f32 = (1. - BODY_ASPECT / PREVIEW_ASPECT) * 0.5;
pub const CHARACTER_U_MAX: f32 = 1. - CHARACTER_U_MIN;

// A source portrait has a fixed camera, private light domain and zero clocks.
// Retain its output while its actual FFX inputs and renderer-visible assets agree.
#[derive(Clone, Copy, PartialEq, Eq)]
struct PortraitOutputStamp {
    storage_domains: [usize; 4],
    asset_epochs: [u64; 4],
    facing: u32,
    ffx_uniform: [u32; 8],
    ffx_wave: bool,
    ffx_filter: bool,
}

/// Viewport, camera and model scale for a stock display-backed body pane.
#[derive(Clone, Copy)]
pub struct StockBodyView {
    pub size: [u32; 2],
    pub camera: benilla_formats::M2PortraitCamera,
    pub root_scale: f32,
}

impl StockBodyView {
    /// PlayerModel's raw camera 1, with the fixed rig at 0x505890 as fallback.
    pub fn from_model(
        bytes: &[u8],
        bounds: benilla_formats::M2Bounds,
        size: [u32; 2],
        display_aspect: f32,
    ) -> Self {
        let authored = benilla_formats::parse_m2_pane_cameras(bytes)
            .get(1)
            .map(|camera| camera.still);
        let target = std::array::from_fn(|i| (bounds.bbox_min[i] + bounds.bbox_max[i]) * 0.5);
        let camera = authored.unwrap_or(benilla_formats::M2PortraitCamera {
            position: [200. / 36., 0., 87. / 36.],
            target,
            roll: 0.,
            fov: 0.5,
            near_clip: 1. / 36.,
            far_clip: 5000.,
        });
        let root_scale = if authored.is_some() {
            1.
        } else {
            (5. / 3.) / (display_aspect * display_aspect + 1.).sqrt()
        };
        Self { size, camera, root_scale }
    }
}

pub struct ActorPreview {
    source_order: crate::runtime::source_order::SourceOrder,
    renderer: Renderer,
    scene: Scene,
    view: ViewInstance,
    camera: Camera,
    camera_world: Affine3A,
    camera_node: NodeHandle,
    root: Option<NodeHandle>,
    model: Option<PublishedModel>,
    decoded: Option<Arc<menilla_assets::DecodedModel>>,
    framing_dirty: bool,
    material_clock: crate::runtime::wow_material_animation::SceneClock,
    #[cfg(feature = "ui")]
    pane_player: Option<crate::runtime::actor_pose::offworld::pane::PanePlayer>,
    kind: PreviewKind,
    clock: SharedSceneClock,
    seconds: f64,
    frame: u64,
    _lights: SourceLightPublisher,
    ffx: SourceFfxGraph,
    context: PreviewContext,
    authored_camera: bool,
    portrait_output: Option<PortraitOutputStamp>,
    portrait_reuses: u64,
    source_portrait: bool,
    stock_body: Option<StockBodyView>,
    portrait_settling: u32,
    retained_output: Option<RetainedTexturePool>,
    #[cfg(feature = "scene-profile")]
    scene_update_serial: u64,
}
impl ActorPreview {
    /// A stable output target, also before the first streamed model is ready.
    pub fn empty(engine: &Engine, kind: PreviewKind) -> Result<Self> {
        Self::empty_sized(engine, kind, false, None)
    }
    /// Native source booths use 631's 256-square stills. Existing viewer/model
    /// preview targets retain their independent dimensions and framing profile.
    pub fn source_portrait(engine: &Engine) -> Result<Self> {
        Self::empty_sized(engine, PreviewKind::UnitPortrait, true, None)
    }
    pub fn stock_body(engine: &Engine, view: StockBodyView) -> Result<Self> {
        Self::empty_sized(engine, PreviewKind::CharacterPane, false, Some(view))
    }

    fn empty_sized(
        engine: &Engine,
        kind: PreviewKind,
        source_portrait: bool,
        stock_body: Option<StockBodyView>,
    ) -> Result<Self> {
        let (w, h) = if let Some(stock) = stock_body {
            stock.size.into()
        } else if source_portrait {
            (256, 256)
        } else if kind == PreviewKind::UnitPortrait {
            (128, 128)
        } else {
            (832, 640)
        };
        let mut renderer = engine
            .renderer
            .create_offscreen_view(w, h)
            .map_err(|e| anyhow::anyhow!("source preview target: {e}"))?;
        renderer.set_render_path(myth::renderer::RenderPath::HighFidelity);
        #[cfg(not(target_arch = "wasm32"))]
        if source_portrait {
            renderer.set_pipeline_compilation_mode(PipelineCompilationMode::Background);
        }
        let mut scene = Scene::new();
        scene
            .background
            .set_mode(if kind == PreviewKind::UnitPortrait {
                BackgroundMode::color(0.004391443, 0.003501016, 0.003095975)
            } else {
                BackgroundMode::color_with_alpha(0., 0., 0., 0.)
            });
        let camera = Camera::new_perspective(
            30.,
            if kind == PreviewKind::UnitPortrait {
                1.
            } else {
                w as f32 / h as f32
            },
            0.02,
        );
        let camera_node = scene.add_camera(camera.clone());
        scene.active_camera = Some(camera_node);
        let mut lights = SourceLightPublisher::new();
        let (header, probe) = light_rows(kind);
        if let Some(probe) = probe {
            anyhow::ensure!(
                lights.replace_static_probe("character pane", probe) == Some(0),
                "preview probe must occupy source slot zero"
            );
        }
        lights.publish_frame(&header, Vec3::ZERO, &[])?;
        Ok(Self {
            source_order: crate::runtime::source_order::SourceOrder::preview(),
            renderer,
            scene,
            view: ViewInstance::new(),
            camera,
            camera_world: Affine3A::IDENTITY,
            camera_node,
            root: None,
            model: None,
            decoded: None,
            framing_dirty: false,
            material_clock: crate::runtime::wow_material_animation::SceneClock::local(),
            #[cfg(feature = "ui")]
            pane_player: None,
            kind,
            clock: SharedSceneClock::default(),
            seconds: 0.,
            frame: 0,
            _lights: lights,
            ffx: SourceFfxGraph::new(FfxExit::LinearDecoded, wgpu::TextureFormat::Rgba8UnormSrgb)?,
            context: Default::default(),
            authored_camera: false,
            portrait_output: None,
            portrait_reuses: 0,
            source_portrait,
            stock_body,
            portrait_settling: 0,
            retained_output: None,
            #[cfg(feature = "scene-profile")]
            scene_update_serial: 0,
        })
    }
    /// Reuse the actual published actor, textures and per-view light domain.
    pub fn load(
        engine: &Engine,
        model: &PublishedModel,
        portrait: Option<benilla_formats::M2PortraitCamera>,
        kind: PreviewKind,
    ) -> Result<Self> {
        let mut view = Self::empty(engine, kind)?;
        anyhow::ensure!(
            view.set_model(engine, model, portrait.map(Into::into), None)?,
            "source actor prefab is not resident"
        );
        Ok(view)
    }
    /// Install transactionally, retaining the previous actor and target until ready.
    /// Decoded hosts reuse their typed source pose/equipment data; raw viewer
    /// publications keep their existing runtime binding without reparsing an MPQ.
    pub fn set_model(
        &mut self,
        engine: &Engine,
        model: &PublishedModel,
        portrait: Option<crate::runtime::actor_pose::PreparedPortraitCamera>,
        decoded: Option<Arc<menilla_assets::DecodedModel>>,
    ) -> Result<bool> {
        self.install_model(engine, model, portrait, decoded, false)
    }

    /// Install the live copy a stock PlayerModel, DressUpModel or TabardModel built.
    #[cfg(feature = "ui")]
    pub fn set_pane_model(
        &mut self,
        engine: &Engine,
        model: &PublishedModel,
        decoded: Arc<menilla_assets::DecodedModel>,
    ) -> Result<bool> {
        self.set_pane_model_with_equipment(engine, model, decoded, None)
    }

    /// Freeze the equipment of a copied unit, or use the pane's own assembled props.
    #[cfg(feature = "ui")]
    pub fn set_pane_model_with_equipment(
        &mut self,
        engine: &Engine,
        model: &PublishedModel,
        decoded: Arc<menilla_assets::DecodedModel>,
        mirror: Option<&crate::runtime::source_equipment::PaneEquipment>,
    ) -> Result<bool> {
        if !self.install_model(engine, model, None, Some(decoded), true)? {
            return Ok(false);
        }
        let root = self.root.expect("installed pane root");
        let equipment = crate::runtime::source_equipment::binding(&self.scene, root);
        let grip = equipment.map_or([false; 2], |equipment| {
            if let Some(mirror) = mirror {
                equipment.apply_pane_copy(&mut self.scene, mirror);
            }
            equipment.hand_grip()
        });
        if let Some(player) = &self.pane_player {
            player.set_grip(grip);
        }
        Ok(true)
    }

    fn install_model(
        &mut self,
        engine: &Engine,
        model: &PublishedModel,
        portrait: Option<crate::runtime::actor_pose::PreparedPortraitCamera>,
        decoded: Option<Arc<menilla_assets::DecodedModel>>,
        _play_pane_arms: bool,
    ) -> Result<bool> {
        let Some(prefab) = engine.assets.prefabs.get(model.handle) else {
            return Ok(false);
        };
        let (mut camera, camera_world, authored) = if let Some(view) = self.stock_body {
            let record = view.camera;
            let aspect = view.size[0] as f32 / view.size[1] as f32;
            let eye = menilla_assets::wow_to_myth(record.position);
            let target = menilla_assets::wow_to_myth(record.target);
            let up = Quat::from_axis_angle((target - eye).normalize(), record.roll) * Vec3::Y;
            (
                Camera::new_perspective(
                    (record.fov / (aspect * aspect + 1.).sqrt()).to_degrees(),
                    aspect,
                    record.near_clip,
                ),
                Affine3A::from_mat4(Mat4::look_at_rh(eye, target, up).inverse()),
                true,
            )
        } else if self.source_portrait {
            let anchors = decoded
                .as_ref()
                .and_then(|d| d.source_info.as_ref())
                .and_then(|i| i.portrait.as_ref())
                .ok_or_else(|| anyhow::anyhow!("source portrait framing not resident"))?;
            let (fov, near, world) = anchors.frame();
            (
                Camera::new_perspective(fov.to_degrees(), 1., near),
                world,
                anchors.camera.is_some(),
            )
        } else {
            framing(model, portrait, self.kind)
        };
        camera.set_aa_mode(AntiAliasingMode::fxaa());
        camera.update_view_projection(&camera_world);
        let root = self.scene.instantiate(prefab.as_ref());
        if let Some(view) = self.stock_body {
            self.scene.edit_node(root).set_scale(view.root_scale);
        }
        let clock = crate::runtime::wow_material_animation::SceneClock::local();
        #[cfg(feature = "ui")]
        let mut pane_player = None;
        let installed = if let Some(decoded) = decoded.as_ref() {
            let idle = decoded.metadata["clips"]["idle"]
                .as_str()
                .or_else(|| {
                    let idle = model.idle_sequence?;
                    model.clips.iter().find(|clip| clip.sequence == idle)
                        .map(|clip| clip.name.as_str())
                })
                .unwrap_or("idle");
            let install_idle = |scene: &mut Scene| {
                crate::runtime::actor_pose::offworld::install(scene, root, decoded, idle, &clock)
            };
            #[cfg(feature = "ui")]
            let pose = if _play_pane_arms {
                crate::runtime::actor_pose::offworld::pane::install(
                    &mut self.scene, root, decoded, idle, &clock,
                ).map(|player| pane_player = player)
            } else {
                install_idle(&mut self.scene)
            };
            #[cfg(not(feature = "ui"))]
            let pose = install_idle(&mut self.scene);
            pose.and_then(|_| {
                crate::runtime::wow_material_animation::install_with_lighting(
                    &mut self.scene,
                    &engine.assets,
                    root,
                    decoded,
                    &clock,
                    ModelAnimationKind::Unit,
                    Some(self._lights.bindings()),
                )
                .map(|_| ())
            })
            .and_then(|_| {
                menilla_assets::billboard::attach_fixed(&mut self.scene, root, camera_world)
                    .map(|_| ())
            })
        } else {
            model.attach_runtime_with_lighting(
                &mut self.scene,
                &engine.assets,
                root,
                self.camera_node,
                self.clock.clone(),
                ModelAnimationKind::Unit,
                self._lights.bindings(),
            )
        };
        if let Err(error) = installed {
            self.scene.remove_node(root);
            return Err(error);
        }
        if decoded.is_none() {
            if let Some(clip) = model
                .idle_sequence
                .and_then(|slot| model.clips.iter().find(|c| c.sequence == slot))
                .or_else(|| model.clips.iter().find(|c| c.anim_id == 0))
            {
                if let Some(mixer) = self.scene.animation_mixers.get_mut(root) {
                    mixer.play(&clip.name);
                }
            }
        }
        if let Some(old) = self.root.replace(root) {
            self.scene.remove_node(old);
        }
        self.model = Some(model.clone());
        self.portrait_output = None;
        self.portrait_settling = if self.source_portrait { 4 } else { 0 };
        self.framing_dirty = self.kind == PreviewKind::CharacterPane
            && decoded.is_some()
            && self.stock_body.is_none();
        self.decoded = decoded;
        #[cfg(feature = "ui")]
        {
            self.pane_player = pane_player;
        }
        self.material_clock = clock;
        self.camera = camera;
        self.camera_world = camera_world;
        self.authored_camera = authored;
        let (_, rotation, position) = camera_world.to_scale_rotation_translation();
        self.scene.edit_node_transform(self.camera_node, |t| {
            t.rotation = rotation;
            t.position = position;
        });
        Ok(true)
    }
    pub fn frames(&self) -> u64 {
        self.frame
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn readback_pixels(&mut self) -> Result<Vec<u8>> {
        self.renderer.readback_pixels().map_err(Into::into)
    }
    pub fn set_context(&mut self, context: PreviewContext) {
        self.context = context;
    }
    pub fn settled(&self) -> bool {
        self.ready() && self.portrait_settling == 0 && self.portrait_output.is_some()
    }
    /// The retained target contains a submitted, complete source portrait.
    pub fn source_portrait_output_ready(&self) -> bool {
        self.kind == PreviewKind::UnitPortrait && self.portrait_output.is_some()
    }
    pub fn ready(&self) -> bool {
        self.root.is_some() && self.frame > 0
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
    /// Use versioned targets for a consumer that can retain an earlier frame.
    pub fn enable_retained_output(&mut self) {
        self.retained_output.get_or_insert_with(Default::default);
    }

    pub fn retained_view(&self) -> Option<RetainedTextureView> {
        self.retained_output.as_ref()?.current()
    }
    #[cfg(feature = "scene-profile")]
    pub fn scene_profile(&self) -> serde_json::Value {
        let mut sample = scene_profile_snapshot(&self.scene, self.scene_update_serial);
        sample["owner_kind"] = serde_json::json!(match self.kind {
            PreviewKind::UnitPortrait => "unit_portrait",
            PreviewKind::CharacterPane => "character_preview",
        });
        sample["rendered_frames"] = serde_json::json!(self.frame);
        sample["portrait_reuses"] = serde_json::json!(self.portrait_reuses);
        sample["settled"] = serde_json::json!(self.settled());
        sample
    }
    /// Apply this copy's engine arm before rendering. Its end answers that serial once.
    #[cfg(feature = "ui")]
    pub fn step_pane_arm(
        &mut self,
        arm: benilla_ui::widget::PaneArm,
        now: f64,
        rng: &mut menilla_assets::source_creature_animation::AnimRng,
    ) -> Option<u64> {
        self.pane_player.as_mut()?.step(arm, now, self.material_clock.now(), rng)
    }

    pub fn render(&mut self, engine: &Engine, facing: f32, dt: f32) -> Result<()> {
        if let Some(prepared) = self.prepare_render(engine, facing, dt) {
            prepared.render()?;
        }
        Ok(())
    }

    /// Publish the pose, material state and camera for one private view. A
    /// reusable portrait or a preview without a model needs no new submission.
    pub fn prepare_render<'a>(
        &'a mut self,
        engine: &'a Engine,
        facing: f32,
        dt: f32,
    ) -> Option<PreparedPreviewRender<'a>> {
        let root = self.root?;
        // Unknown raw-viewer runtime adapters keep their ordinary update path.
        // Typed source portraits freeze both pose and material clocks at zero.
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
        let portrait_output = (self.kind == PreviewKind::UnitPortrait && self.decoded.is_some())
            .then(|| PortraitOutputStamp::capture(&engine.assets, facing, frame));
        if self.portrait_settling == 0
            && portrait_output.is_some()
            && portrait_output == self.portrait_output
        {
            self.portrait_reuses += 1;
            return None;
        }
        let dt = if self.kind == PreviewKind::UnitPortrait {
            0.
        } else {
            dt.clamp(0., 0.1)
        };
        self.seconds += f64::from(dt);
        self.material_clock.advance(dt);
        #[cfg(feature = "ui")]
        if let Some(player) = self.pane_player.as_mut() {
            if let Some(age) = player.age() {
                // The pose, equipment material reader and global tracks share this pane clock.
                self.seconds = age;
                self.material_clock.set_local_time(age);
            } else {
                player.idle_at(self.material_clock.now());
            }
        }
        self.clock.set(self.seconds);
        if self.kind == PreviewKind::CharacterPane {
            self.scene
                .edit_node(root)
                .set_rotation(Quat::from_rotation_y(facing));
        }
        self.scene.update(&Input::default(), dt.clamp(0., 0.1));
        #[cfg(feature = "scene-profile")]
        {
            self.scene_update_serial = self.scene_update_serial.wrapping_add(1);
        }
        if self.framing_dirty {
            if let Some(world) = self
                .decoded
                .as_ref()
                .and_then(|model| posed_preview_points(&self.scene, root, model))
                .and_then(|points| frame_preview_points(&points))
            {
                self.camera_world = world;
                let (_, rotation, position) = world.to_scale_rotation_translation();
                self.scene.edit_node_transform(self.camera_node, |t| {
                    t.rotation = rotation;
                    t.position = position;
                });
            }
            self.framing_dirty = false;
        }
        // Source unit portraits use World; a character pane uses ShadeSel::Rig,
        // probe zero and fog off. Override view-owned words after material sampling.
        let mut nodes = vec![root];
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
        self.source_order
            .prepare_scene(&mut self.scene, &engine.assets);
        let retained = if let Some(output) = &mut self.retained_output {
            let texture = self.renderer.headless_texture()?;
            let size = [texture.width(), texture.height()];
            let device = self.renderer.device()?;
            let slot = output.acquire(|| {
                RetainedTextureView::srgb_output(device, size, "Source actor preview")
            })?;
            Some((output, slot))
        } else {
            None
        };
        // An attempted render can no longer reuse the previous stamp.
        self.portrait_output = None;
        Some(PreparedPreviewRender {
            publication: self.scene.publish_frame(),
            renderer: &mut self.renderer,
            view: &mut self.view,
            camera: self.camera.sample(),
            camera_world: self.camera_world,
            source_order: &mut self.source_order,
            assets: &engine.assets,
            ffx: &mut self.ffx,
            frame,
            facing,
            frame_count: &mut self.frame,
            portrait_output,
            accepted_output: &mut self.portrait_output,
            settling: &mut self.portrait_settling,
            retained,
        })
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"model":self.model.as_ref().map(|m|&m.path),"kind":format!("{:?}",self.kind),"authored_camera":self.authored_camera,"frames":self.frame,"portrait_output_reuses":self.portrait_reuses,"source_light_domain":"independent","camera_node":format!("{:?}",self.camera_node),"root":format!("{:?}",self.root)})
    }
}

/// One scene publication for the preview's same-device private target.
#[must_use = "render or drop the prepared actor preview"]
pub struct PreparedPreviewRender<'a> {
    publication: SceneFrame<'a>,
    renderer: &'a mut Renderer,
    view: &'a mut ViewInstance,
    camera: CameraSample,
    camera_world: Affine3A,
    source_order: &'a mut crate::runtime::source_order::SourceOrder,
    assets: &'a AssetServer,
    ffx: &'a mut SourceFfxGraph,
    frame: ffx::FfxFrame,
    facing: f32,
    frame_count: &'a mut u64,
    portrait_output: Option<PortraitOutputStamp>,
    accepted_output: &'a mut Option<PortraitOutputStamp>,
    settling: &'a mut u32,
    retained: Option<(&'a mut RetainedTexturePool, usize)>,
}

impl PreparedPreviewRender<'_> {
    pub fn render(self) -> Result<()> {
        let Self {
            publication,
            renderer,
            view,
            camera,
            camera_world,
            source_order,
            assets,
            ffx,
            frame,
            facing,
            frame_count,
            portrait_output,
            accepted_output,
            settling,
            retained,
        } = self;
        let frozen = source_order.freeze(&publication, camera_world)?;
        let previous_attempt = renderer.latest_rdg_diagnostics().map(|d| d.attempt_id());
        let Some(composer) = renderer.begin_view(
            myth::renderer::ViewWorld::with_transparent_companions(
                &publication,
                frozen.depth_companions(),
            ),
            view,
            &camera,
            assets,
            FrameTime {
                frame_count: *frame_count,
                ..Default::default()
            },
        ) else {
            return Ok(());
        };
        drop(publication);
        let source = Cell::new(None);
        let source = &source;
        let target = retained.as_ref().map(|(output, slot)| output.target(*slot));
        composer
            .with_transparent_order_provider(move |view| source_order.resolve_frozen(&frozen, view))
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
                let destination = target.map_or(bb.surface_out, |target| {
                    target.import_attachment(graph, "Source retained actor preview")
                });
                let surface_out = ffx
                    .wire_into(graph, source, destination, frame)
                    .expect("source preview output");
                GraphBlackboard { surface_out, ..bb }
            })
            .render();
        *frame_count += 1;
        let pipeline_status = renderer.pipeline_compilation_status();
        if pipeline_status.failed > 0 {
            bail!(
                "Background preview graphics pipeline compilation failed for {} request(s)",
                pipeline_status.failed
            );
        }
        // Pending pipelines, missing assets and failed submissions must retry.
        // Epochs bracket rendering so publication cannot bless stale output.
        let diag = renderer.latest_rdg_diagnostics();
        if diag
            .as_ref()
            .is_some_and(|d| Some(d.attempt_id()) != previous_attempt && d.queue_submitted())
        {
            if let Some((output, slot)) = retained {
                output.publish(slot);
            }
        }
        if diag.as_ref().is_some_and(|d| {
            Some(d.attempt_id()) != previous_attempt && d.outcome() == RdgAttemptOutcome::Submitted
        }) && pipeline_status.all_ready()
            && portrait_output
                == portrait_output.map(|_| PortraitOutputStamp::capture(assets, facing, frame))
        {
            *accepted_output = portrait_output;
            *settling = settling.saturating_sub(1);
        }
        Ok(())
    }
}

impl PortraitOutputStamp {
    fn capture(assets: &AssetServer, facing: f32, frame: ffx::FfxFrame) -> Self {
        Self {
            storage_domains: [
                Arc::as_ptr(&assets.geometries) as usize,
                Arc::as_ptr(&assets.materials) as usize,
                Arc::as_ptr(&assets.textures) as usize,
                Arc::as_ptr(&assets.images) as usize,
            ],
            asset_epochs: [
                assets.geometries.global_version(),
                assets.materials.global_version(),
                assets.textures.global_version(),
                assets.images.global_version(),
            ],
            facing: facing.to_bits(),
            ffx_uniform: frame.uniform.map(f32::to_bits),
            ffx_wave: frame.wave,
            ffx_filter: frame.filter,
        }
    }
}

fn framing(
    model: &PublishedModel,
    portrait: Option<crate::runtime::actor_pose::PreparedPortraitCamera>,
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

/// Measure the body geometry actually published for this outfit, after the source idle
/// animation and exact billboard/parent-arm palette have run. The source idle
/// metadata is an importer diagnostic, not the live renderer's framing bound.
/// Indexed vertices only: hidden geosets have already been removed upstream,
/// and unused vertices or skeleton pivots must not move the preview camera.
/// Hand-held items are rendered normally but do not shrink the body to fit a
/// long weapon's complete turn. Keep head/shoulder equipment in the body fit.
pub fn posed_preview_points(
    scene: &Scene,
    root: NodeHandle,
    model: &menilla_assets::DecodedModel,
) -> Option<Vec<Vec3>> {
    let root_inverse = scene.world_transform(root)?.inverse();
    let mut palette = Vec::with_capacity(model.bones.len());
    if !model.bones.is_empty() {
        let rig = scene.animation_mixers.get(root)?.rig();
        for bone in &model.bones {
            let node = rig
                .bones
                .iter()
                .copied()
                .find(|&node| scene.name(node) == Some(bone.name.as_str()))?;
            palette
                .push(Mat4::from(root_inverse * scene.world_transform(node)?) * bone.inverse_bind);
        }
    }
    let mut points = Vec::new();
    for (batch, mesh) in model.meshes.iter().enumerate() {
        let handheld = model.metadata["appearance"]["attachments"]
            .as_array()
            .is_some_and(|attachments| {
                attachments.iter().any(|item| {
                    let source = item["source_m2"]
                        .as_str()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let start = item["mesh_start"].as_u64().unwrap_or(u64::MAX);
                    let count = item["mesh_count"].as_u64().unwrap_or(0);
                    (source.starts_with("item\\objectcomponents\\weapon\\")
                        || source.starts_with("item\\objectcomponents\\shield\\"))
                        && (start..start.saturating_add(count)).contains(&(batch as u64))
                })
            });
        if handheld {
            continue;
        }
        let mut seen = vec![false; mesh.positions.len()];
        for &index in &mesh.indices {
            let index = index as usize;
            if *seen.get(index)? {
                continue;
            }
            seen[index] = true;
            let original = Vec3::from(*mesh.positions.get(index)?);
            let point = if palette.is_empty() {
                original
            } else {
                let joints = mesh.joints.get(index)?;
                let weights = mesh.weights.get(index)?;
                let mut point = Vec3::ZERO;
                for lane in 0..4 {
                    if weights[lane] > 0. {
                        point += palette
                            .get(joints[lane] as usize)?
                            .transform_point3(original)
                            * weights[lane];
                    }
                }
                point
            };
            if !point.is_finite() {
                return None;
            }
            points.push(point);
        }
    }
    (!points.is_empty()).then_some(points)
}

/// Keep the source body's vertical axis fixed on screen throughout a turn.
/// Fit the body's full yaw sweep once per outfit: chasing a rotated AABB center
/// makes an asymmetric weapon translate and zoom the body while dragging.
pub fn frame_preview_points(points: &[Vec3]) -> Option<Affine3A> {
    if points.is_empty() {
        return None;
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for &point in points {
        if !point.is_finite() {
            return None;
        }
        min = min.min(point);
        max = max.max(point);
    }
    if !min.is_finite() || !max.is_finite() {
        return None;
    }
    // M2 character geometry rotates about its authored model origin. Do not
    // move this axis toward the center of an equipped weapon's bounds.
    let target = Vec3::new(0., (min.y + max.y) * 0.5, 0.);
    let vertical = (30f32.to_radians() * 0.5).tan() * 0.86;
    let horizontal = vertical * BODY_ASPECT;
    let mut distance = 0.1f32;
    for &point in points {
        let radius = point.x.hypot(point.z);
        // Exact maxima over yaw of |x| / tan(fov) - z and |y| / tan(fov) - z.
        distance = distance
            .max(radius * (1. + horizontal.recip().powi(2)).sqrt())
            .max((point.y - target.y).abs() / vertical + radius)
            .max(0.06 + radius);
    }
    Some(Affine3A::from_mat4(
        Mat4::look_at_rh(target - Vec3::Z * distance, target, Vec3::Y).inverse(),
    ))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "portrait_gpu_tests.rs"]
mod portrait_gpu_tests;
