//! Source ModelFFX scene owner, independent of the window and session transport.
//! benilla 63167449: ui_script/glue_scene.rs and portrait/glue_booth.rs.
//! Each VM/pane/SetModel instance retains its own scene; only the shown scene ticks.
use anyhow::{ensure, Context, Result};
use benilla_formats::{Chain, CharCreateCatalog, CreatureCatalog, M2PortraitCamera};
use benilla_protocol::{
    Character, CHARACTER_FLAG_GHOST, CHARACTER_FLAG_HIDE_CLOAK, CHARACTER_FLAG_HIDE_HELM,
};
use benilla_ui::{
    script::{GlueScenePane, UiScript, VmKind},
    widget::{FrameHandle, InstalledCamera},
};
use menilla_assets::{
    appearance::{
        client::{self, ClientAppearanceRequest},
        virtual_items::VirtualItem,
    },
    material_animation::ModelAnimationKind,
    model_lighting::{prop_probe_coeffs, ModelLightHeader},
    retained_texture::{RetainedTexturePool, RetainedTextureView},
    source_light_gpu::SourceLightPublisher,
    source_world_lights::StaticM2LightInput,
    surface_material::WowSurfaceMaterial,
    DecodedModel, PublishedModel, SharedSceneClock,
};
use menilla_world::{
    effects::{EffectsRuntime, OwnerKind, SourceEffectFrame},
    environment::ffx::{
        self,
        graph::{SceneDomain, SceneStage, SourceFfxGraph, SourceGammaScene},
        FfxExit, FfxGlow, FfxInput, FfxSwitches, GlueFfx,
    },
    presentation::{
        glue::{self, SceneFog},
        SourceGammaPresentation,
    },
    runtime::{
        actor_pose::offworld,
        source_order::SourceOrder,
        wow_material_animation::{self, SceneClock},
    },
};
use myth::{
    assets::AssetServer,
    prelude::*,
    renderer::{
        graph::core::{GraphBlackboard, HookStage},
        renderer::FrameTime,
        view::ViewInstance,
        Renderer,
    },
    resources::{AntiAliasingMode, Input},
    scene::{CameraSample, SceneFrame},
};
use std::{
    cell::Cell,
    sync::{Arc, Mutex},
};

type StageKey = (FrameHandle, u64);

/// One private same-device target, sampled by StockUi at the original ModelFFX draw.
/// No additional main-window composer and no process/environment authority lives here.
pub struct GlueSceneRenderer {
    chain: Chain,
    create: CharCreateCatalog,
    creatures: CreatureCatalog,
    families: benilla_formats::CreatureFamilies,
    size: (u32, u32),
    session: u64,
    stages: Vec<(StageKey, Stage)>,
    current: Option<StageKey>,
    shown: Option<FrameHandle>,
    visible: bool,
    ffx: GlueFfx,
    switches: FfxSwitches,
}
impl GlueSceneRenderer {
    pub fn new(_engine: &Engine, mut chain: Chain, size: (u32, u32)) -> Result<Self> {
        let create = CharCreateCatalog::load(&mut chain)?;
        let creatures = benilla_formats::load_creature_catalog(&mut chain)?;
        let families = benilla_formats::load_creature_families(&mut chain)?;
        Ok(Self {
            chain,
            create,
            creatures,
            families,
            size,
            session: 0,
            stages: Vec::new(),
            current: None,
            shown: None,
            visible: false,
            ffx: GlueFfx::Shown,
            switches: FfxSwitches::default(),
        })
    }
    #[cfg(feature = "scene-profile")]
    pub fn scene_profiles(&self) -> Vec<serde_json::Value> {
        self.stages
            .iter()
            .map(|(key, stage)| {
                let mut sample = menilla_world::presentation::preview::scene_profile_snapshot(
                    &stage.scene,
                    stage.scene_update_serial,
                );
                sample["owner_kind"] = serde_json::json!("glue");
                sample["current"] = serde_json::json!(self.current == Some(*key));
                sample["visible"] = serde_json::json!(self.visible && self.current == Some(*key));
                sample
            })
            .collect()
    }
    pub fn resize(&mut self, size: (u32, u32)) {
        self.size = size;
    }

    /// Feed once after the Glue VM's frame. `standing` is its actual built roster
    /// record, selected through glue_standing_guid; creation reads its source cells.
    pub fn update(
        &mut self,
        engine: &Engine,
        script: Option<&UiScript>,
        standing: Option<&Character>,
        dt: f32,
    ) -> Result<()> {
        let script = script.filter(|s| s.vm_kind() == VmKind::Glue);
        let session = script.map_or(0, UiScript::session);
        if session != self.session {
            self.stages.clear();
            self.current = None;
            self.shown = None;
            self.session = session;
            self.ffx = GlueFfx::Shown;
        }
        let Some(script) = script else {
            self.visible = false;
            return Ok(());
        };
        self.stages
            .retain(|(key, _)| script.glue_pane(key.0).is_some_and(|p| p.instance == key.1));
        let shown = script.glue_scene();
        let shown_handle = shown.as_ref().map(|p| p.handle);
        if shown_handle.is_some() && shown_handle != self.shown {
            self.ffx = GlueFfx::Shown;
        }
        self.shown = shown_handle;
        self.visible = shown.is_some();
        let pane = shown.or_else(|| self.current.and_then(|k| script.glue_pane(k.0)));
        let Some(pane) = pane else {
            self.current = None;
            return Ok(());
        };
        let key = (pane.handle, pane.instance);
        self.current = Some(key);
        self.switches = FfxSwitches {
            master: cvar_on(script, "ffx"),
            glow: cvar_on(script, "ffxGlow"),
            death: cvar_on(script, "ffxDeath"),
        };
        let viewport = pane_view(self.size, pane.rect).context("ModelFFX has an empty viewport")?;
        if !self.stages.iter().any(|(k, _)| *k == key) {
            let stage = Stage::load(engine, &self.chain, &pane, viewport)?;
            self.stages.push((key, stage));
        }
        let stage = &mut self
            .stages
            .iter_mut()
            .find(|(k, _)| *k == key)
            .expect("loaded stage")
            .1;
        let look = if pane.select {
            standing
                .filter(|c| Some(c.guid) == script.glue_standing_guid())
                .map(select_request)
        } else if pane.create {
            script.glue_create_look().map(|look| {
                let mut request = ClientAppearanceRequest {
                    race: look.race,
                    sex: look.sex,
                    skin: look.skin,
                    face: look.face,
                    hair_style: look.hair_style,
                    hair_color: look.hair_color,
                    facial_hair: look.facial_hair,
                    sheath: 1,
                    ..Default::default()
                };
                for item in self.create.start_outfit(look.race, look.class, look.sex) {
                    if let Some(slot) = equip_slot(item.inv_type) {
                        request.equipment[slot] = VirtualItem {
                            display: item.display_id,
                            inventory_type: Some(item.inv_type),
                            ..Default::default()
                        };
                    }
                }
                // SelectCharacter's wardrobe loop omits ranged (0x472bfe), including create.
                request.equipment[17] = VirtualItem::default();
                request
            })
        } else {
            None
        };
        let ghost = pane.select && standing.is_some_and(|c| c.flags & CHARACTER_FLAG_GHOST != 0);
        self.ffx = if pane.create {
            GlueFfx::Shown
        } else if look.is_some() {
            if ghost {
                GlueFfx::SelectGhost
            } else {
                GlueFfx::SelectLiving
            }
        } else {
            self.ffx
        };
        stage.sync_lighting(engine, &pane, ghost)?;
        stage.sync_character(
            engine,
            &mut self.chain,
            &self.create,
            &self.creatures,
            look.as_ref(),
        )?;
        stage.sync_pet(
            engine,
            &self.chain,
            &self.creatures,
            &self.families,
            standing.filter(|_| pane.select && !ghost),
        )?;
        stage.camera(engine, &self.chain, &pane, viewport, self.size)?;
        stage.resize(viewport);
        let yaw = if pane.select {
            script.glue_select_cells().facing
        } else if pane.create {
            script.glue_create_facing()
        } else {
            0.
        };
        let step_ms = if self.visible {
            benilla_ui::widget::pane_clock_step_ms(dt)
        } else {
            0
        };
        stage.clock_ms = stage.clock_ms.saturating_add(step_ms);
        stage.last_step = step_ms as f32 * 0.001;
        stage.shared_clock.set(stage.clock_ms as f64 * 0.001);
        stage.material_clock.advance(stage.last_step);
        stage.seat(yaw)?;
        stage.scene.update(&Input::default(), stage.last_step);
        #[cfg(feature = "scene-profile")]
        {
            stage.scene_update_serial = stage.scene_update_serial.wrapping_add(1);
        }
        if let Some(error) = stage.seat_error.lock().expect("glue seat result").take() {
            anyhow::bail!(error);
        }
        stage.publish_materials(engine);
        Ok(())
    }
    /// Publish the shown pane after its one update, before StockUi prepares its
    /// draws. Consume the returned frame before reading the pane's texture.
    pub fn prepare_render<'a>(&'a mut self, engine: &'a Engine) -> Option<PreparedGlueRender<'a>> {
        let key = self.current.filter(|_| self.visible)?;
        let (_, stage) = self
            .stages
            .iter_mut()
            .find(|(current, _)| *current == key)?;
        stage.prepare_render(&engine.assets, self.ffx, self.switches)
    }

    pub fn render(&mut self, engine: &Engine) -> Result<()> {
        if let Some(prepared) = self.prepare_render(engine) {
            prepared.render();
        }
        Ok(())
    }

    /// Unorm view of the presented gamma bytes; UI composites in gamma and decodes once.
    pub fn retained_view(&self) -> Option<RetainedTextureView> {
        if !self.visible {
            return None;
        }
        let stage = &self
            .stages
            .iter()
            .find(|(k, _)| Some(*k) == self.current)?
            .1;
        stage.output.current()
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"owner":"source ModelFFX","visible":self.visible,"vm":self.session,
            "retained_stages":self.stages.len(),"ffx":format!("{:?}",self.ffx),
            "stages":self.stages.iter().map(|(_,s)| serde_json::json!({"model":s.path,"clock_ms":s.clock_ms,
                "frames":s.frame,"viewport":s.size,"standing":s.character.as_ref().map(|b|&b.key),
                "standing_state":s.standing_diagnostics(),"eye":s.eye.to_array(),"target":s.target.to_array(),
                "pet":s.pet.as_ref().map(|p|p.display),"effects":s.effects.stats(),
                "depth_primes":s.order.depth_primes()})).collect::<Vec<_>>()})
    }
}

struct Standing {
    key: String,
    path: String,
    root: NodeHandle,
    _model: PublishedModel,
    _decoded: Arc<DecodedModel>,
    attached: f64,
}
struct Pet {
    display: u32,
    level: u32,
    family: u32,
    root: NodeHandle,
    _model: PublishedModel,
    scale: f32,
}
struct Stage {
    path: String,
    renderer: Renderer,
    scene: Scene,
    view: ViewInstance,
    camera: Camera,
    camera_world: Affine3A,
    eye: Vec3,
    target: Vec3,
    camera_node: NodeHandle,
    root: NodeHandle,
    _model: PublishedModel,
    decoded: Arc<DecodedModel>,
    seats: Arc<Mutex<Vec<SeatTarget>>>,
    seat_error: Arc<Mutex<Option<String>>>,
    lights: SourceLightPublisher,
    header: ModelLightHeader,
    points: Vec<menilla_assets::model_lighting::PackedPointLight>,
    fog: Option<SceneFog>,
    ghost: bool,
    held_camera: Option<(InstalledCamera, Option<M2PortraitCamera>)>,
    character: Option<Standing>,
    pet: Option<Pet>,
    effects: EffectsRuntime,
    shared_clock: SharedSceneClock,
    material_clock: SceneClock,
    clock_ms: u64,
    last_step: f32,
    #[cfg(feature = "scene-profile")]
    scene_update_serial: u64,
    frame: u64,
    size: [u32; 2],
    output: RetainedTexturePool,
    ffx: SourceFfxGraph,
    order: SourceOrder,
}
impl Stage {
    fn standing_diagnostics(&self) -> Option<serde_json::Value> {
        let body = self.character.as_ref()?;
        let frame = self.scene.world_transform(body.root)?;
        let (scale, rotation, position) = frame.to_scale_rotation_translation();
        let mut nodes = vec![body.root];
        let mut meshes = 0;
        let mut visible = 0;
        while let Some(node) = nodes.pop() {
            if let Some(n) = self.scene.node(node) {
                nodes.extend_from_slice(n.children());
                if self.scene.mesh(node).is_some() {
                    meshes += 1;
                    visible += usize::from(n.visible);
                }
            }
        }
        Some(
            serde_json::json!({"source_meshes":body._decoded.meshes.len(),
            "source_triangles":body._decoded.meshes.iter().map(|m|m.indices.len()/3).sum::<usize>(),
            "render_meshes":meshes,"visible_meshes":visible,"scale":scale.to_array(),
            "position":position.to_array(),"rotation":rotation.to_array(),
            "source_bounds":body._decoded.metadata["bounds"],
            "origin_clip":self.camera.unjittered_view_projection_matrix().project_point3(position).to_array()}),
        )
    }
    fn load(engine: &Engine, chain: &Chain, pane: &GlueScenePane, size: [u32; 2]) -> Result<Self> {
        let path = benilla_formats::m2_file_name(&pane.path).context("ModelFFX file is not M2")?;
        let attachments = benilla_formats::parse_m2_attachments(&chain.read(&path)?)?;
        let decoded = Arc::new(menilla_assets::decode_model(chain, &path, &[], false)?);
        let mut lights = SourceLightPublisher::new();
        let source = StaticM2LightInput::from_metadata(&decoded.metadata)?;
        let fog = scene_fog(pane);
        let light = glue::authored_lighting(&source.lights, fog, Vec3::ZERO);
        ensure!(
            lights.replace_static_probe("glue scene", light.probe) == Some(0),
            "glue probe must occupy slot zero"
        );
        lights.publish_prepacked_frame(&light.header, &light.points)?;
        let model = menilla_assets::publish_decoded_model(
            &engine.assets,
            &decoded,
            Some(lights.bindings()),
        )?;
        let mut renderer = engine.renderer.create_offscreen_view(size[0], size[1])?;
        renderer.set_render_path(myth::renderer::RenderPath::HighFidelity);
        let mut scene = Scene::new();
        scene
            .background
            .set_mode(BackgroundMode::color_with_alpha(0., 0., 0., 0.));
        SourceGammaPresentation::configure_tone_mapping(&mut scene);
        scene.bloom.set_enabled(false);
        scene.ssao.set_enabled(false);
        scene.ssgi.set_enabled(false);
        scene.ssr.set_enabled(false);
        scene.ssss.set_enabled(false);
        let mut camera = Camera::new_perspective(30., size[0] as f32 / size[1] as f32, 0.1);
        camera.set_aa_mode(AntiAliasingMode::fxaa());
        let camera_node = scene.add_camera(camera.clone());
        scene.active_camera = Some(camera_node);
        let root = scene.instantiate(
            engine
                .assets
                .prefabs
                .get(model.handle)
                .context("glue prefab missing")?
                .as_ref(),
        );
        let material_clock = SceneClock::local();
        let shared_clock = SharedSceneClock::default();
        attach_model(
            &mut scene,
            engine,
            root,
            &decoded,
            &material_clock,
            &lights,
            0.,
        )?;
        menilla_assets::source_order_metadata::set_no_depth_fill(&scene, root, true);
        let seats = Arc::new(Mutex::new(Vec::new()));
        let seat_error = Arc::new(Mutex::new(None));
        let rig_nodes = scene
            .animation_mixers
            .get(root)
            .map_or(&[][..], |m| m.rig().bones.as_slice());
        // Myth's animation rig is a DFS of every named node, including the
        // model root and meshes. Attachments index the M2 skeleton instead.
        let count = decoded
            .source_rig
            .as_ref()
            .map_or(0, |r| r.skeleton.bones.len());
        let bones = stage_bone_nodes(
            &scene,
            rig_nodes,
            decoded.bones.iter().take(count).map(|b| b.name.as_str()),
        )?;
        let pivots = decoded.source_rig.as_ref().map_or(Vec::new(), |r| {
            r.skeleton.bones.iter().map(|b| b.pivot).collect()
        });
        let mut owner = myth::scene::BehaviorMetadata::new(format!("glue-seats-{root:?}"));
        owner.owner = myth::scene::BehaviorOwner::Node(root);
        owner.phase = myth::scene::BehaviorPhase::AfterAnimation;
        scene.add_behavior(
            owner,
            StageSeats {
                targets: seats.clone(),
                error: seat_error.clone(),
                bones,
                pivots,
                attachments,
            },
        )?;
        let mut effects = EffectsRuntime::default();
        effects.register_model(chain, &model)?;
        effects.attach(
            &mut scene,
            root,
            camera_node,
            &model,
            shared_clock.clone(),
            OwnerKind::Model,
        )?;
        Ok(Self {
            path,
            renderer,
            scene,
            view: ViewInstance::new(),
            camera,
            camera_node,
            camera_world: Affine3A::IDENTITY,
            eye: Vec3::ZERO,
            target: Vec3::NEG_Z,
            root,
            _model: model,
            decoded,
            seats,
            seat_error,
            lights,
            header: light.header,
            points: light.points,
            fog,
            ghost: false,
            held_camera: None,
            character: None,
            pet: None,
            effects,
            shared_clock,
            material_clock,
            clock_ms: 0,
            last_step: 0.,
            #[cfg(feature = "scene-profile")]
            scene_update_serial: 0,
            frame: 0,
            size,
            output: RetainedTexturePool::default(),
            ffx: SourceFfxGraph::new(FfxExit::LinearDecoded, wgpu::TextureFormat::Rgba8UnormSrgb)?,
            order: SourceOrder::default(),
        })
    }
    fn resize(&mut self, size: [u32; 2]) {
        if self.size != size {
            self.size = size;
            self.renderer.resize(size[0], size[1]);
            self.output = RetainedTexturePool::default();
        }
    }
    fn sync_lighting(&mut self, _engine: &Engine, pane: &GlueScenePane, ghost: bool) -> Result<()> {
        let fog = scene_fog(pane);
        if self.fog == fog && self.ghost == ghost {
            return Ok(());
        }
        let source = StaticM2LightInput::from_metadata(&self.decoded.metadata)?;
        let mut light = glue::authored_lighting(&source.lights, fog, Vec3::ZERO);
        if ghost {
            let ambient = [26. / 255., 56. / 255., 85. / 255.];
            light = glue::authored_lighting(&[], fog, Vec3::ZERO);
            menilla_assets::model_lighting::pack_model_core_rows(
                &mut light.header.rows,
                ambient,
                [0.; 3],
                Vec3::NEG_Y,
            );
            light.probe = prop_probe_coeffs(
                ambient,
                &[(Vec3::Y, [94. / 255., 153. / 255., 198. / 255.])],
            );
        }
        self.lights.remove_probe("glue scene");
        ensure!(
            self.lights.replace_static_probe("glue scene", light.probe) == Some(0),
            "glue probe zero changed"
        );
        self.lights
            .publish_prepacked_frame(&light.header, &light.points)?;
        self.header = light.header;
        self.points = light.points;
        self.fog = fog;
        self.ghost = ghost;
        Ok(())
    }
    fn sync_character(
        &mut self,
        engine: &Engine,
        chain: &mut Chain,
        create: &CharCreateCatalog,
        creatures: &CreatureCatalog,
        request: Option<&ClientAppearanceRequest>,
    ) -> Result<()> {
        let Some(request) = request else {
            if let Some(body) = self.character.take() {
                self.scene.remove_node(body.root);
            }
            return Ok(());
        };
        let display = create
            .body_display(request.race, request.sex)
            .context("glue body display missing")?;
        let body = creatures
            .model(display)
            .context("glue body model missing")?;
        let key = client::key(&body.model_path, request);
        if self.character.as_ref().is_some_and(|c| c.key == key) {
            return Ok(());
        }
        let appearance = client::prepare(chain, &body.model_path, request)?;
        let model = menilla_assets::publish_decoded_appearance_source(
            &engine.assets,
            &appearance.key,
            &appearance.decoded,
            self.lights.bindings(),
        )?;
        let root = self.scene.instantiate(
            engine
                .assets
                .prefabs
                .get(model.handle)
                .context("glue character prefab missing")?
                .as_ref(),
        );
        let attached = self
            .character
            .as_ref()
            .filter(|c| c.path.eq_ignore_ascii_case(&body.model_path))
            .map_or(self.material_clock.now(), |c| c.attached);
        attach_model(
            &mut self.scene,
            engine,
            root,
            &appearance.decoded,
            &self.material_clock,
            &self.lights,
            attached,
        )?;
        offworld::bind_glue_character_grip(&self.scene, root, &appearance.decoded);
        self.effects.register_model(chain, &model)?;
        self.effects.attach(
            &mut self.scene,
            root,
            self.camera_node,
            &model,
            self.shared_clock.clone(),
            OwnerKind::Model,
        )?;
        if let Some(old) = self.character.take() {
            self.scene.remove_node(old.root);
        }
        self.character = Some(Standing {
            key,
            path: body.model_path,
            root,
            _model: model,
            _decoded: appearance.decoded,
            attached,
        });
        Ok(())
    }
    fn sync_pet(
        &mut self,
        engine: &Engine,
        chain: &Chain,
        creatures: &CreatureCatalog,
        families: &benilla_formats::CreatureFamilies,
        standing: Option<&Character>,
    ) -> Result<()> {
        let Some(record) = standing.filter(|c| c.pet_display_id != 0) else {
            if let Some(pet) = self.pet.take() {
                self.scene.remove_node(pet.root);
            }
            return Ok(());
        };
        if self.pet.as_ref().is_some_and(|p| {
            p.display == record.pet_display_id
                && p.level == record.pet_level
                && p.family == record.pet_family
        }) {
            return Ok(());
        }
        let source = creatures
            .model(record.pet_display_id)
            .context("glue pet display missing")?;
        let decoded = Arc::new(menilla_assets::decode_model(
            chain,
            &source.model_path,
            &source.textures,
            false,
        )?);
        let model = menilla_assets::publish_decoded_model(
            &engine.assets,
            &decoded,
            Some(self.lights.bindings()),
        )?;
        let root = self.scene.instantiate(
            engine
                .assets
                .prefabs
                .get(model.handle)
                .context("glue pet prefab missing")?
                .as_ref(),
        );
        attach_model(
            &mut self.scene,
            engine,
            root,
            &decoded,
            &self.material_clock,
            &self.lights,
            self.material_clock.now(),
        )?;
        self.effects.register_model(chain, &model)?;
        self.effects.attach(
            &mut self.scene,
            root,
            self.camera_node,
            &model,
            self.shared_clock.clone(),
            OwnerKind::Model,
        )?;
        let scale = families
            .pet_scale(record.pet_family, record.pet_level)
            .or_else(|| creatures.model_scale(record.pet_display_id))
            .unwrap_or(1.);
        if let Some(old) = self.pet.take() {
            self.scene.remove_node(old.root);
        }
        self.pet = Some(Pet {
            display: record.pet_display_id,
            level: record.pet_level,
            family: record.pet_family,
            root,
            _model: model,
            scale,
        });
        Ok(())
    }
    fn camera(
        &mut self,
        _engine: &Engine,
        chain: &Chain,
        pane: &GlueScenePane,
        size: [u32; 2],
        window: (u32, u32),
    ) -> Result<()> {
        let chosen = pane.camera.as_ref();
        let record = if let Some(chosen) = chosen {
            if !self.held_camera.as_ref().is_some_and(|(c, _)| c == chosen) {
                let file = benilla_formats::m2_file_name(&chosen.file)
                    .context("glue camera file is not M2")?;
                let bytes = chain.read(&file)?;
                let record = benilla_formats::parse_m2_pane_cameras(&bytes)
                    .get(chosen.index as usize)
                    .map(|c| c.still);
                self.held_camera = Some((chosen.clone(), record));
            }
            self.held_camera.as_ref().and_then(|(_, r)| *r)
        } else {
            None
        };
        let (mut camera, world) = if let Some(record) = record {
            let c = glue::authored_camera(&record, size[0] as f32 / size[1] as f32, Vec3::ZERO)?;
            (c.camera, c.world)
        } else {
            orthographic_camera(pane, window)?
        };
        camera.set_aa_mode(AntiAliasingMode::fxaa());
        camera.update_view_projection(&world);
        let (_, rotation, position) = world.to_scale_rotation_translation();
        self.scene.edit_node_transform(self.camera_node, |t| {
            t.rotation = rotation;
            t.position = position;
        });
        self.eye = world.translation.into();
        self.target = self.eye + world.transform_vector3(Vec3::NEG_Z);
        self.camera = camera;
        self.camera_world = world;
        Ok(())
    }
    fn seat(&mut self, yaw: f32) -> Result<()> {
        let mut seats = self.seats.lock().expect("glue seat inputs");
        seats.clear();
        if let Some(body) = &self.character {
            seats.push(SeatTarget {
                id: 0,
                root: body.root,
                yaw,
                scale: 1.,
            });
        }
        if let Some(pet) = &self.pet {
            seats.push(SeatTarget {
                id: 1,
                root: pet.root,
                yaw: 0.,
                scale: pet.scale,
            });
        }
        Ok(())
    }
    fn publish_materials(&self, engine: &Engine) {
        for root in std::iter::once(self.root)
            .chain(self.character.as_ref().map(|c| c.root))
            .chain(self.pet.as_ref().map(|p| p.root))
        {
            let mut nodes = vec![root];
            while let Some(node) = nodes.pop() {
                if let Some(n) = self.scene.node(node) {
                    nodes.extend_from_slice(n.children());
                }
                if let Some(material) = self
                    .scene
                    .mesh(node)
                    .and_then(|m| engine.assets.materials.get(m.material))
                {
                    if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                        surface.set_source_tag(63);
                        surface.set_source_origin(Vec4::ZERO);
                        surface.set_source_anchor(Vec4::ZERO);
                        let mut sun = surface.sun_scale();
                        sun.x = 2.;
                        surface.set_sun_scale(sun);
                    }
                }
            }
        }
    }
    fn prepare_render<'a>(
        &'a mut self,
        assets: &'a AssetServer,
        glue: GlueFfx,
        switches: FfxSwitches,
    ) -> Option<PreparedGlueRender<'a>> {
        let device = self.renderer.device()?;
        let slot = self.output.acquire(|| {
            RetainedTextureView::srgb_output(device, self.size, "Source Glue model preview")
        })?;
        self.camera.update_view_projection(&self.camera_world);
        self.effects.prepare_frame_with_axes(
            self.camera.unjittered_view_projection_matrix(),
            self.eye,
            self.target,
            self.camera_world.transform_vector3(Vec3::X),
            self.camera_world.transform_vector3(Vec3::Y),
            Some(SourceEffectFrame::new(
                self.header,
                self.points.clone(),
                Vec3::ZERO,
            )),
        );
        self.order.prepare_scene(&mut self.scene, assets);
        let frame = ffx::frame(FfxInput {
            view: FfxGlow::GLUE_SCENE,
            world_live: false,
            zone_glow: None,
            glue,
            ghost: false,
            drunk_fraction: 0.,
            eye_liquid: None,
            elapsed_ms: self.clock_ms,
            switches,
            dither: false,
        });
        Some(PreparedGlueRender {
            publication: self.scene.publish_frame(),
            renderer: &mut self.renderer,
            view: &mut self.view,
            camera: self.camera.sample(),
            camera_world: self.camera_world,
            assets,
            order: &mut self.order,
            effects: self.effects.pass(),
            ffx: &mut self.ffx,
            frame,
            frame_count: &mut self.frame,
            output: &mut self.output,
            slot,
        })
    }
}

/// One source ModelFFX pane ready to draw on its same-device private target.
#[must_use = "render or drop the prepared Glue scene"]
pub struct PreparedGlueRender<'a> {
    publication: SceneFrame<'a>,
    renderer: &'a mut Renderer,
    view: &'a mut ViewInstance,
    camera: CameraSample,
    camera_world: Affine3A,
    assets: &'a AssetServer,
    order: &'a mut SourceOrder,
    effects: &'a mut menilla_assets::effects::WowEffectPass,
    ffx: &'a mut SourceFfxGraph,
    frame: ffx::FfxFrame,
    frame_count: &'a mut u64,
    output: &'a mut RetainedTexturePool,
    slot: usize,
}

impl PreparedGlueRender<'_> {
    pub fn render(self) {
        let Self {
            publication,
            renderer,
            view,
            camera,
            camera_world,
            assets,
            order,
            effects,
            ffx,
            frame,
            frame_count,
            output,
            slot,
        } = self;
        let frozen = order
            .freeze(&publication, camera_world)
            .expect("prepared glue source order");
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
            return;
        };
        drop(publication);
        let color = Cell::new(None);
        let depth = Cell::new(None);
        let target = output.target(slot);
        composer
            .with_transparent_order_provider(move |view| order.resolve_frozen(&frozen, view))
            .add_custom_pass(HookStage::BeforePostProcess, |_, bb| {
                color.set(bb.scene_color);
                depth.set(bb.scene_depth);
                bb
            })
            .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| {
                let gamma = effects
                    .wire_gamma_hdr(graph, color.take().expect("source glue HDR"), depth.take())
                    .expect("glue effects HDR");
                let source = SourceGammaScene::checked(
                    graph,
                    gamma,
                    SceneDomain::AuthoredGamma,
                    SceneStage::CompleteWorldBeforeUi,
                )
                .expect("glue source scene domain");
                let destination = target.import_attachment(graph, "Source retained Glue model");
                let surface_out = ffx
                    .wire_into(graph, source, destination, frame)
                    .expect("glue FFX output");
                GraphBlackboard { surface_out, ..bb }
            })
            .render();
        *frame_count += 1;
        if renderer
            .latest_rdg_diagnostics()
            .is_some_and(|d| Some(d.attempt_id()) != previous_attempt && d.queue_submitted())
        {
            output.publish(slot);
        }
    }
}

#[derive(Clone, Copy)]
struct SeatTarget {
    id: u16,
    root: NodeHandle,
    yaw: f32,
    scale: f32,
}
struct StageSeats {
    targets: Arc<Mutex<Vec<SeatTarget>>>,
    error: Arc<Mutex<Option<String>>>,
    bones: Vec<NodeHandle>,
    pivots: Vec<[f32; 3]>,
    attachments: Vec<benilla_formats::M2Attachment>,
}
fn stage_bone_nodes<'a>(
    scene: &Scene,
    rig_nodes: &[NodeHandle],
    authored_names: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<NodeHandle>> {
    authored_names
        .into_iter()
        .map(|name| {
            rig_nodes
                .iter()
                .copied()
                .find(|&node| scene.name(node) == Some(name))
                .with_context(|| format!("glue stage source bone missing: {name}"))
        })
        .collect()
}
impl SceneLogic for StageSeats {
    fn update(&mut self, scene: &mut Scene, _: &Input, _: f32) {
        let targets = self.targets.lock().expect("glue seat inputs").clone();
        for target in targets {
            let result = (|| -> Result<()> {
                let attachment = self
                    .attachments
                    .iter()
                    .find(|a| a.id == target.id)
                    .context("glue stage attachment missing")?;
                let index = attachment.bone as usize;
                let bone = *self.bones.get(index).context("glue seat bone missing")?;
                let pivot = *self.pivots.get(index).context("glue seat pivot missing")?;
                let local = menilla_assets::wow_to_myth(attachment.position)
                    - menilla_assets::wow_to_myth(pivot);
                let mut frame = scene
                    .world_transform(bone)
                    .context("glue stage live bone missing")?;
                frame.translation = frame.transform_point3(local).into();
                let own = Affine3A::from_scale_rotation_translation(
                    Vec3::splat(target.scale),
                    Quat::from_rotation_y(target.yaw),
                    Vec3::ZERO,
                );
                // The source's stage_seat composes the child's own turn/scale
                // under the whole authored bone matrix before decomposing TRS.
                let (scale, rotation, position) = (frame * own).to_scale_rotation_translation();
                scene.edit_node_transform(target.root, |t| {
                    t.position = position;
                    t.rotation = rotation;
                    t.scale = scale;
                });
                Ok(())
            })();
            if let Err(error) = result {
                *self.error.lock().expect("glue seat result") = Some(error.to_string());
            }
        }
    }
}

fn attach_model(
    scene: &mut Scene,
    engine: &Engine,
    root: NodeHandle,
    decoded: &DecodedModel,
    clock: &SceneClock,
    lights: &SourceLightPublisher,
    attached: f64,
) -> Result<()> {
    if !decoded.bones.is_empty() {
        let idle = decoded.metadata["clips"]["idle"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                decoded
                    .source_rig
                    .as_ref()
                    .and_then(|r| r.animations.first())
                    .map(|a| format!("anim_{}_seq_{}", a.anim_id, a.seq_index))
            })
            .context("glue idle sequence missing")?;
        offworld::install_looping_at(scene, root, decoded, &idle, clock, attached)?;
    }
    wow_material_animation::install_with_lighting(
        scene,
        &engine.assets,
        root,
        decoded,
        clock,
        ModelAnimationKind::Unit,
        Some(lights.bindings()),
    )?;
    Ok(())
}
fn scene_fog(pane: &GlueScenePane) -> Option<SceneFog> {
    pane.fog.map(|f| SceneFog {
        rgb: f.rgb(),
        near: f.near,
        far: f.far,
    })
}
fn cvar_on(script: &UiScript, name: &str) -> bool {
    script
        .cvar(name)
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(1)
        != 0
}
fn pane_view(window: (u32, u32), rect: Option<[f32; 4]>) -> Option<[u32; 2]> {
    let [l, r, t, b] = rect.unwrap_or([0., 1., 0., 1.]);
    let x = |v: f32, n: u32| (v.clamp(0., 1.) * n as f32).round() as u32;
    let size = [
        x(r, window.0).saturating_sub(x(l, window.0)),
        x(b, window.1).saturating_sub(x(t, window.1)),
    ];
    (size[0] > 0 && size[1] > 0).then_some(size)
}
fn orthographic_camera(pane: &GlueScenePane, window: (u32, u32)) -> Result<(Camera, Affine3A)> {
    let h = window.1.max(1) as f32;
    let diag = (window.0 as f32 / h).hypot(1.);
    let unit = (5. / 3. * pane.model_scale * pane.layout_scale * h).max(f32::EPSILON);
    let layout = diag * h;
    let pos = Vec3::from_array(pane.position) * pane.layout_scale * layout;
    let [l, r, t, b] = pane.rect.unwrap_or([0., 1., 0., 1.]);
    let rect = Vec2::new((r - l) * window.0 as f32, (b - t) * h);
    ensure!(rect.min_element() > 0., "empty orthographic glue rectangle");
    let (sin, cos) = (-pane.facing).sin_cos();
    let unturn = |v: Vec2| Vec2::new(cos * v.x - sin * v.y, sin * v.x + cos * v.y);
    let centre = unturn((rect * 0.5 - pos.truncate()) / unit);
    let eye = menilla_assets::wow_to_myth([centre.x, centre.y, -pos.z / unit]);
    let up = unturn(Vec2::Y);
    let direction = menilla_assets::wow_to_myth([0., 0., -1.]);
    let world = Affine3A::from_mat4(
        Mat4::look_at_rh(
            eye,
            eye + direction,
            menilla_assets::wow_to_myth([up.x, up.y, 0.]),
        )
        .inverse(),
    );
    Ok((
        Camera::new_orthographic(
            rect.y / unit * 0.5,
            rect.x / rect.y,
            -500. * layout / unit,
            500. * layout / unit,
        ),
        world,
    ))
}
fn select_request(c: &Character) -> ClientAppearanceRequest {
    let mut request = ClientAppearanceRequest {
        race: c.race,
        sex: c.gender.min(1),
        skin: c.skin,
        face: c.face,
        hair_style: c.hair_style,
        hair_color: c.hair_color,
        facial_hair: c.facial_hair,
        show_helmet: c.flags & CHARACTER_FLAG_HIDE_HELM == 0,
        show_cloak: c.flags & CHARACTER_FLAG_HIDE_CLOAK == 0,
        sheath: 1,
        ..Default::default()
    };
    for (slot, item) in c.equipment.iter().enumerate() {
        request.equipment[slot] = VirtualItem {
            display: item.display_id,
            inventory_type: Some(item.inventory_type),
            ..Default::default()
        };
    }
    request.equipment[17] = VirtualItem::default();
    request
}
pub(super) fn equip_slot(inv: u8) -> Option<usize> {
    Some(match inv {
        1 => 0,
        2 => 1,
        3 => 2,
        4 => 3,
        5 | 20 => 4,
        6 => 5,
        7 => 6,
        8 => 7,
        9 => 8,
        10 => 9,
        16 => 14,
        13 | 17 | 21 => 15,
        14 | 22 | 23 => 16,
        15 | 25 | 26 => 17,
        19 => 18,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires installed WoW data and a headless GPU"]
    fn installed_character_select_redress_changes_only_the_equipped_hand() {
        let data = std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA");
        let mut chain = Chain::open(std::path::Path::new(&data)).unwrap();
        let create = CharCreateCatalog::load(&mut chain).unwrap();
        let creatures = benilla_formats::load_creature_catalog(&mut chain).unwrap();
        let mut engine = Engine::default();
        pollster::block_on(engine.init_headless(320, 240, None)).unwrap();
        let script = UiScript::new_glue().unwrap();
        let backdrop = glue::character_select_scene(1).unwrap();
        script.run(&format!(r#"CreateFrame("ModelFFX","Stage"):SetModel([[{backdrop}]])"#)).unwrap();
        let mut stage =
            Stage::load(&engine, &chain, &script.glue_scene().unwrap(), [320, 240]).unwrap();
        let mut roster = crate::client::tests::character();
        let mut pose = |character: &Character| -> [Vec<Quat>; 2] {
            stage
                .sync_character(
                    &engine,
                    &mut chain,
                    &create,
                    &creatures,
                    Some(&select_request(character)),
                )
                .unwrap();
            stage.scene.update(&Input::default(), 0.);
            let body = stage.character.as_ref().unwrap();
            let rig = body._decoded.source_rig.as_ref().unwrap();
            let mixer = stage.scene.animation_mixers.get(body.root).unwrap();
            let joints = stage_bone_nodes(
                &stage.scene,
                &mixer.rig().bones,
                body._decoded
                    .bones
                    .iter()
                    .take(rig.skeleton.bones.len())
                    .map(|b| b.name.as_str()),
            )
            .unwrap();
            [(8, 12), (13, 17)].map(|(lo, hi)| {
                rig.skeleton
                    .bones
                    .iter()
                    .zip(&joints)
                    .filter(|(bone, _)| (lo..=hi).contains(&bone.key_bone))
                    .map(|(_, &joint)| {
                        stage.scene.node(joint).unwrap().transform
                            .local_affine_override().expect("source-sampled finger")
                            .to_scale_rotation_translation().1
                    })
                    .collect()
            })
        };
        let bare = pose(&roster);
        assert!(bare.iter().all(|hand| !hand.is_empty()));
        let changed = |hands: &[Vec<Quat>; 2]| -> [bool; 2] {
            std::array::from_fn(|i| {
                hands[i]
                    .iter()
                    .zip(&bare[i])
                    .any(|(a, b)| a.dot(*b).abs() < 0.9999)
            })
        };
        roster.equipment[15].display_id = 2398; // Raider Shortsword
        roster.equipment[15].inventory_type = 21;
        assert_eq!(changed(&pose(&roster)), [true, false]);
        roster.equipment[16] = roster.equipment[15];
        roster.equipment[16].inventory_type = 22;
        assert_eq!(changed(&pose(&roster)), [true, true]);
        roster.equipment[15] = Default::default();
        assert_eq!(changed(&pose(&roster)), [false, true]);
        roster.equipment[16].display_id = 18730; // Shield_Round_A_01, on the forearm
        roster.equipment[16].inventory_type = 14;
        assert_eq!(changed(&pose(&roster)), [false, false]);
        roster.equipment[16] = Default::default();
        assert_eq!(changed(&pose(&roster)), [false, false]);
    }

    #[test]
    fn stage_attachment_indexes_source_bones_instead_of_myth_named_node_order() {
        let mut scene = Scene::new();
        let root = scene.add_node(myth::scene::Node::new());
        let bone_1 = scene.add_node(myth::scene::Node::new());
        let mesh = scene.add_node(myth::scene::Node::new());
        let bone_0 = scene.add_node(myth::scene::Node::new());
        let body = scene.add_node(myth::scene::Node::new());
        for (node, name) in [
            (root, "stage"),
            (bone_1, "m2_bone_1"),
            (mesh, "batch_0"),
            (bone_0, "m2_bone_0"),
        ] {
            scene.set_name(node, name);
        }
        scene.edit_node_transform(bone_0, |t| {
            t.position = Vec3::new(10., 20., 30.);
            t.scale = Vec3::new(2., 3., 4.);
        });
        scene.update(&Input::default(), 0.);
        let bones = stage_bone_nodes(
            &scene,
            &[root, bone_1, mesh, bone_0],
            ["m2_bone_0", "m2_bone_1"],
        )
        .unwrap();
        assert_eq!(bones, [bone_0, bone_1]);
        let error = Arc::new(Mutex::new(None));
        let mut seats = StageSeats {
            targets: Arc::new(Mutex::new(vec![SeatTarget {
                id: 0,
                root: body,
                yaw: 0.,
                scale: 0.5,
            }])),
            error: error.clone(),
            bones,
            pivots: vec![[1., 2., 3.], [0.; 3]],
            attachments: vec![benilla_formats::M2Attachment {
                id: 0,
                bone: 0,
                position: [4., 6., 8.],
            }],
        };
        seats.update(&mut scene, &Input::default(), 0.);
        assert!(error.lock().unwrap().is_none());
        scene.update(&Input::default(), 0.);
        let (scale, _, position) = scene
            .world_transform(body)
            .unwrap()
            .to_scale_rotation_translation();
        assert!(
            position.distance(Vec3::new(2., 35., 18.)) < 1e-6,
            "seat includes the authored pivot-relative offset and the right bone: {position:?}"
        );
        assert!(
            scale.distance(Vec3::new(1., 1.5, 2.)) < 1e-6,
            "the whole source scale survives the child's own scale: {scale:?}"
        );
    }
    #[test]
    fn orthographic_model_frame_maps_the_authored_layout_to_the_pane_corners() {
        let script = UiScript::new_glue().unwrap();
        script
            .run("CreateFrame('ModelFFX','Stage'):SetModel('x.mdx')")
            .unwrap();
        let mut pane = script.glue_scene().unwrap();
        pane.rect = Some([0., 600. / 1920., 0., 400. / 1080.]);
        pane.model_scale = 1.5;
        pane.layout_scale = 0.8;
        pane.position = [0.05, 0.02, 0.1];
        let (mut camera, world) = orthographic_camera(&pane, (1920, 1080)).unwrap();
        camera.update_view_projection(&world);
        let unit = 2160.;
        let layout = 1080. * (16_f32 / 9.).hypot(1.);
        let pos = Vec3::from_array(pane.position) * 0.8 * layout / unit;
        let at = |p: Vec3| {
            let clip = camera.unjittered_view_projection_matrix()
                * menilla_assets::wow_to_myth(p.to_array()).extend(1.);
            clip.truncate().truncate() / clip.w
        };
        assert!(at(-pos).distance(Vec2::splat(-1.)) < 1e-5);
        assert!(at(Vec3::new(600. / unit, 400. / unit, 0.) - pos).distance(Vec2::ONE) < 1e-5);
        assert!((camera.near() + 500. * layout / unit).abs() < 1e-3);
        assert!((camera.far() - 500. * layout / unit).abs() < 1e-3);
    }
}
