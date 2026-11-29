//! Myth implementation of the pinned benilla world boundary.
//!
//! The MPQ, DBC, M2, ADT and WMO algorithms remain in the unchanged upstream
//! format crates. This module owns scene instances, residency and the view;
//! it has no combat, progression, account or survivors simulation dependency.
pub mod atmosphere;
mod camera;
pub mod coords;
pub mod effects;
pub mod environment;
mod inspection;
mod interior;
#[cfg(not(target_arch = "wasm32"))]
pub mod loading;
#[cfg(not(target_arch = "wasm32"))]
mod owned_world;
pub mod presentation;
mod residency;
pub mod runtime;
#[cfg(all(feature = "test-support", not(target_arch = "wasm32")))]
#[doc(hidden)]
pub mod snapshot_fixture;
pub mod sound;
mod static_world;
#[cfg(not(target_arch = "wasm32"))]
mod terrain_textures;
#[cfg(not(target_arch = "wasm32"))]
pub use terrain_textures::InitialTerrainUploads;
#[cfg(feature = "ui")]
pub mod ui;

pub use camera::FlyInput;
pub use interior::ModelPublicationProfile;
#[cfg(not(target_arch = "wasm32"))]
pub use loading::ClientWorldLoad;
pub use menilla_assets::static_gx::ResidentPrewarmStatus;
#[cfg(not(target_arch = "wasm32"))]
pub use owned_world::{OwnedWorldComposition, WorldRenderCache};

use anyhow::{Context, Result, ensure};
use benilla_formats::{Chain, LightCatalog, MapTiles, TileMesh, WdtReader, WowVersion};
use effects::{EffectsRuntime, OwnerKind, SourceEffectFrame};
use interior::WorldRooms;
use menilla_assets::{
    LayerCache, PublishedModel, PublishedTerrainTile, SharedSceneClock,
    material_animation::ModelAnimationKind,
    model_material::ShadeSelector,
    model_lighting::{
        LightingSampleInput, ModelLightHeader, ResolvedModelLighting, WmoCrossfade,
        sample_model_lighting,
    },
    myth_to_wow,
    source_light_gpu::SourceLightPublisher,
    wow_to_myth,
};
use menilla_assets::{
    environment_data::PlacementId, source_liquid::CameraProjection, source_wmo_portal::CameraQuery,
};
use myth::{animation::LoopMode, prelude::*};
use runtime::source_world_time::WorldTime;
use serde_json::{Value, json};
#[cfg(feature = "ui")]
use std::sync::Arc;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Cursor,
    path::PathBuf,
    time::Duration,
};
use web_time::Instant;

#[derive(Clone, Debug)]
pub struct ViewOptions {
    pub data: PathBuf,
    pub map: String,
    pub anchor_wow: [f32; 3],
    pub model: Option<String>,
    pub display_id: Option<u32>,
    pub tile_radius: u32,
    /// Whole game minute of day, using the original half-minute DBC bands.
    pub minute: u32,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            data: PathBuf::new(),
            map: "Azeroth".into(),
            anchor_wow: [-8949.95, -132.49, 83.53],
            model: None,
            display_id: None,
            tile_radius: 0,
            minute: 720,
        }
    }
}

#[derive(Default, Debug)]
pub struct WorldStats {
    pub map: String,
    pub tiles: usize,
    pub terrain_chunks: usize,
    pub doodads: usize,
    pub wmos: usize,
    pub models: usize,
    pub actor_clips: usize,
    pub actor_drawable_batches: usize,
    /// Definitions counted once per distinct resident source path. These are
    /// pending backend work, never an assertion of active or drawn particles.
    pub unique_resident_models: usize,
    pub geometry_free_models: usize,
    pub pending_particle_emitter_defs: usize,
    pub pending_ribbon_emitter_defs: usize,
    pub load_errors: Vec<String>,
}

struct ModelEntry {
    model: PublishedModel,
}

struct PlacedObject {
    root: NodeHandle,
    // Original absolute source-render SRT, never derived from mutable scene state.
    source_transform: menilla_assets::environment_data::SourceTransform,
    model_keys: Vec<String>,
    holders: usize,
    colliders: Vec<(NodeHandle, String)>,
}

/// The same WMO root and source-ordered MODD children while they publish.
struct PlacementBuild {
    identity: (bool, u32),
    root: NodeHandle,
    placement_id: PlacementId,
    source_transform: menilla_assets::environment_data::SourceTransform,
    model_keys: Vec<String>,
    colliders: Vec<(NodeHandle, String)>,
    children: std::collections::VecDeque<(usize, benilla_formats::WmoDoodad)>,
}

struct TileResident {
    root: NodeHandle,
    _terrain: PublishedTerrainTile,
    chunks: usize,
    source: String,
    objects: Vec<(bool, u32)>,
}

type DecodedTile = ((u32, u32), Result<TileMesh>);

/// All tiles in this demand have finished decoding before a cross-tile MDDF
/// samples MCSH. A placement belongs to the tile under its origin for this
/// query, independently of which tile references its unique ID first.
fn adt_placement_shadows(tiles: &[DecodedTile]) -> BTreeMap<(u32, u32), bool> {
    let chunks: BTreeMap<_, _> = tiles.iter().filter_map(|(location, tile)| {
        Some((*location, tile.as_ref().ok()?.chunks.as_slice()))
    }).collect();
    let mut shadows = BTreeMap::new();
    for tile in tiles.iter().filter_map(|(_, tile)| tile.as_ref().ok()) {
        for d in &tile.doodads {
            let [x, y, _] = d.position;
            if let Some(chunks) = chunks.get(&benilla_formats::world_to_tile(x, y)) {
                shadows.entry((x.to_bits(), y.to_bits())).or_insert_with(|| {
                    benilla_formats::mcsh_shadowed_at(chunks, d.position).unwrap_or(false)
                });
            }
        }
    }
    shadows
}

/// A complete standalone world view. Keep this owner while its scene is live:
/// resource publications release only after their scene nodes leave residency.
pub struct WorldView {
    placement_profile: Option<BTreeMap<&'static str, (u64, f64, f64)>>,
    scene_handle: myth::assets::SceneHandle,
    client_mode: bool,
    last_client_window: Option<runtime::source_stream_window::StreamWindow>,
    /// Backend-consumed canonical input, not a separately writable CVar. NaN
    /// retains the source window conversion while GPU tables stay finite.
    client_window_farclip: f32,
    client_focus_wow: Option<[f32; 3]>,
    client_actors: presentation::actors::ClientActors,
    collision_revision: u64,
    client_static_collision_revision: u64,
    #[cfg(feature = "ui")]
    client_minimap_environment: Option<(
        u64,
        Arc<menilla_assets::environment_data::RegionEnvironment>,
        ui::minimap::interior::PreparedInterior,
    )>,
    client_collision_parts: std::cell::RefCell<presentation::actors::ClientCollisionCache>,
    collision_ready_revision: Option<u64>,
    collision_models: BTreeMap<String, benilla_formats::CollisionMesh>,
    source_config: runtime::source_environment_config::SourceEnvironmentConfig,
    options: ViewOptions,
    world_time: Option<WorldTime>,
    consumed_world_time: Option<WorldTime>,
    chain: Chain,
    map_tiles: Option<MapTiles>,
    tiles: BTreeMap<(u32, u32), TileResident>,
    #[cfg(not(target_arch = "wasm32"))]
    terrain_textures: terrain_textures::TerrainTexturePrewarm,
    failed_tiles: BTreeSet<(u32, u32)>,
    failed_placements: BTreeSet<(bool, u32)>,
    placements: BTreeMap<(bool, u32), PlacedObject>,
    models: BTreeMap<String, ModelEntry>,
    /// Failed asynchronous source assets remain failed, like source load handles.
    model_failures: BTreeMap<String, String>,
    wmo_sources: BTreeMap<String, std::sync::Arc<menilla_assets::scene::PreparedWmo>>,
    layer_cache: LayerCache,
    camera: camera::ViewCamera,
    origin: Vec3,
    actor: NodeHandle,
    actor_key: String,
    animation_index: usize,
    paused: bool,
    seconds: f64,
    client_external_clock: bool,
    #[cfg(test)]
    retired_individual_oracle: bool,
    scene_clock: SharedSceneClock,
    last_tile: (u32, u32),
    light_catalog: LightCatalog,
    lights: SourceLightPublisher,
    wmo_fog: WmoCrossfade,
    map_id: u32,
    stats: WorldStats,
    rooms: WorldRooms,
    static_world: static_world::StaticWorld,
    static_gx_pass: menilla_assets::static_gx::StaticGxPass,
    effects: EffectsRuntime,
    atmosphere: Option<atmosphere::Atmosphere>,
    wall_seconds: f64,
    last_light: Option<menilla_assets::model_lighting::ResolvedModelLighting>,
    update_phase_times: [Duration; 5],
    /// Coarse frame diagnostics only; no per-entity clocks or publication gates.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    diagnostic_update_phase_times: [Duration; 16],
    render_preparation_phase_times: [Duration; 3],
    render_preparation_valid: bool,
    /// Actual initial terrain/placement work, independent of presentation time.
    #[cfg(not(target_arch = "wasm32"))]
    initial_load: Option<loading::LoadProgress>,
    #[cfg(not(target_arch = "wasm32"))]
    stream_load: Option<loading::ClientWorldStream>,
    #[cfg(not(target_arch = "wasm32"))]
    async_streaming: bool,
}

/// Published synchronous world inputs for one render composition. The world and
/// scene stay borrowed until the graph is wired or this publication is dropped.
#[must_use = "compose or drop the prepared world frame"]
pub struct PreparedWorldComposition<'a> {
    atmosphere: atmosphere::PreparedAtmosphereFrame<'a>,
    effects: &'a mut EffectsRuntime,
    retained: &'a mut menilla_assets::static_gx::StaticGxPass,
    cohort: Option<myth::renderer::OpaqueDrawReplacementCohort>,
    #[cfg(not(target_arch = "wasm32"))]
    terrain_uploads: Option<terrain_textures::InitialTerrainUploads<'a>>,
    timing: Option<(&'a mut Duration, &'a mut bool, Duration)>,
}

impl<'a> PreparedWorldComposition<'a> {
    pub fn compose(
        self,
        world_labels: [Option<menilla_assets::world_text::WorldTextDraw<'a>>; 2],
    ) -> Option<(myth::renderer::graph::FrameComposer<'a>, atmosphere::GammaGround)> {
        let timing = self
            .timing
            .map(|(elapsed, valid, preparation)| (elapsed, valid, preparation, Instant::now()));
        let composed = self.atmosphere.compose(
            self.effects,
            Some(self.retained),
            self.cohort,
            world_labels,
        );
        #[cfg(not(target_arch = "wasm32"))]
        let composed = if let Some(prewarm) = self.terrain_uploads {
            use myth::renderer::graph::core::HookStage;

            composed.map(|(composer, gamma)| {
                let composer =
                    composer.add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                        prewarm.wire(graph);
                        bb
                    });
                (composer, gamma)
            })
        } else {
            composed
        };
        if let Some((elapsed, valid, preparation, started)) = timing {
            *elapsed = preparation + started.elapsed();
            *valid = composed.is_some();
        }
        composed
    }
}

impl WorldView {
    /// A live accepted client CVar; independent viewers keep their explicit radius.
    pub fn set_client_farclip(&mut self, farclip: f32) -> Result<()> {
        ensure!(self.client_mode, "client farclip requires a client world");
        ensure!(
            farclip.is_nan() || (177. ..=777.).contains(&farclip),
            "invalid client farclip"
        );
        if self.client_window_farclip.to_bits() != farclip.to_bits() {
            let mut config = self.source_config;
            config.farclip = farclip;
            self.set_source_environment_config(config);
        }
        Ok(())
    }
    pub fn set_source_environment_config(
        &mut self,
        mut config: runtime::source_environment_config::SourceEnvironmentConfig,
    ) {
        if self.client_mode {
            self.client_window_farclip = config.farclip;
            // The source callback accepts unordered NaN. Preserve its CVar and
            // window semantics without submitting nonfinite GPU frame rows.
            if !config.farclip.is_finite() {
                config.farclip = self.source_config.farclip;
            }
        }
        self.source_config = config;
        if let Some(atmosphere) = &mut self.atmosphere {
            atmosphere.set_source_config(config);
        }
    }
    pub fn load(engine: &mut Engine, options: ViewOptions) -> Result<Self> {
        Self::load_kind(engine, options, false, None, false)
    }
    /// Source world without an inspected/demo actor. The session supplies every actor.
    pub fn load_client(engine: &mut Engine, options: ViewOptions) -> Result<Self> {
        Self::load_client_kind(engine, options, None, false)
    }
    /// The client's virtual clock is global across map loads. Set it before any
    /// source placement/material/body host captures its attachment time.
    pub fn load_client_at(
        engine: &mut Engine,
        options: ViewOptions,
        virtual_seconds: f64,
    ) -> Result<Self> {
        ensure!(
            virtual_seconds.is_finite() && virtual_seconds >= 0.,
            "invalid client virtual clock"
        );
        Self::load_client_kind(engine, options, Some(virtual_seconds), false)
    }
    fn load_client_kind(
        engine: &mut Engine,
        options: ViewOptions,
        virtual_seconds: Option<f64>,
        deferred: bool,
    ) -> Result<Self> {
        let previous = engine.scene_manager.active_handle();
        let loaded = Self::load_kind(engine, options, true, virtual_seconds, deferred);
        if loaded.is_err() {
            if let Some(failed) = engine
                .scene_manager
                .active_handle()
                .filter(|handle| Some(*handle) != previous)
            {
                engine.scene_manager.remove_scene(failed);
                if let Some(previous) = previous {
                    engine.scene_manager.set_active(previous);
                }
            }
        }
        loaded
    }
    fn load_kind(
        engine: &mut Engine,
        options: ViewOptions,
        client_mode: bool,
        virtual_seconds: Option<f64>,
        deferred: bool,
    ) -> Result<Self> {
        let load_started = web_time::Instant::now();
        eprintln!("menilla load: opening source");
        ensure!(
            options.anchor_wow.iter().all(|p| p.is_finite()),
            "nonfinite viewer anchor"
        );
        ensure!(options.tile_radius <= 2, "viewer tile radius must be 0..=2");
        let mut chain = Chain::open(&options.data)
            .with_context(|| format!("opening MPQ source {}", options.data.display()))?;
        let light_catalog = LightCatalog::load(&mut chain).context("loading world Light DBCs")?;
        let map_catalog = benilla_formats::load_map_catalog(&mut chain)?;
        let map_id = map_ids(&chain)?
            .into_iter()
            .find(|&id| {
                map_catalog
                    .directory(id)
                    .is_some_and(|dir| dir.eq_ignore_ascii_case(&options.map))
            })
            .with_context(|| format!("map directory {} is absent from Map.dbc", options.map))?;
        let wdt_path = format!("World\\Maps\\{0}\\{0}.wdt", options.map);
        let wdt_bytes = chain
            .read(&wdt_path)
            .with_context(|| format!("reading {wdt_path}"))?;
        let wdt = WdtReader::new(Cursor::new(wdt_bytes), WowVersion::Classic).read()?;
        eprintln!(
            "menilla load: source catalogs ready {:.2}s",
            load_started.elapsed().as_secs_f32()
        );
        let global = wdt.global_wmo().cloned();
        let map_tiles = if wdt.is_one_object() {
            None
        } else {
            Some(MapTiles::load(&mut chain, &options.map)?)
        };
        let (width, height) = engine.renderer.size();
        let aspect = if width > 0 && height > 0 {
            width as f32 / height as f32
        } else {
            16. / 9.
        };
        let scene_handle = engine.scene_manager.create_scene();
        engine.scene_manager.set_active(scene_handle);
        let scene = engine
            .scene_manager
            .get_scene_mut(scene_handle)
            .expect("new world scene");
        #[cfg(all(feature = "parallel-scene", not(target_arch = "wasm32")))]
        {
            scene.parallel_world_transforms = true;
        }
        let camera = camera::ViewCamera::new(scene, aspect);
        let origin = wow_to_myth(options.anchor_wow);
        let last_tile =
            benilla_formats::world_to_tile(options.anchor_wow[0], options.anchor_wow[1]);
        let actor = if client_mode {
            NodeHandle::default()
        } else {
            scene.create_node_with_name("viewer_actor_pending")
        };
        let initial_seconds = virtual_seconds.unwrap_or(0.);
        let scene_clock = SharedSceneClock::default();
        scene_clock.set(initial_seconds);
        let mut view = Self {
            placement_profile: std::env::var("MENILLA_PROFILE_PLACEMENT")
                .is_ok_and(|v| v == "1")
                .then(BTreeMap::new),
            scene_handle,
            client_mode,
            last_client_window: None,
            client_window_farclip: 350.,
            client_focus_wow: client_mode.then_some(options.anchor_wow),
            client_actors: Default::default(),
            collision_revision: 1,
            client_static_collision_revision: 1,
            #[cfg(feature = "ui")]
            client_minimap_environment: None,
            client_collision_parts: Default::default(),
            collision_ready_revision: None,
            collision_models: BTreeMap::new(),
            stats: WorldStats {
                map: options.map.clone(),
                ..Default::default()
            },
            options,
            world_time: None,
            consumed_world_time: None,
            chain,
            map_tiles,
            tiles: BTreeMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            terrain_textures: Default::default(),
            failed_tiles: BTreeSet::new(),
            failed_placements: BTreeSet::new(),
            placements: BTreeMap::new(),
            models: BTreeMap::new(),
            model_failures: BTreeMap::new(),
            wmo_sources: BTreeMap::new(),
            layer_cache: LayerCache::default(),
            camera,
            origin,
            actor,
            actor_key: String::new(),
            animation_index: 0,
            paused: false,
            seconds: initial_seconds,
            client_external_clock: virtual_seconds.is_some(),
            #[cfg(test)]
            retired_individual_oracle: false,
            scene_clock,
            last_tile,
            light_catalog,
            lights: SourceLightPublisher::new(),
            static_world: static_world::StaticWorld::default(),
            static_gx_pass: Default::default(),
            wmo_fog: WmoCrossfade::default(),
            map_id,
            rooms: WorldRooms::new(),
            effects: EffectsRuntime::default(),
            atmosphere: None,
            source_config: Default::default(),
            wall_seconds: 0.,
            last_light: None,
            update_phase_times: [Duration::ZERO; 5],
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            diagnostic_update_phase_times: [Duration::ZERO; 16],
            render_preparation_phase_times: [Duration::ZERO; 3],
            render_preparation_valid: false,
            #[cfg(not(target_arch = "wasm32"))]
            initial_load: deferred.then(loading::LoadProgress::default),
            #[cfg(not(target_arch = "wasm32"))]
            stream_load: None,
            #[cfg(not(target_arch = "wasm32"))]
            async_streaming: deferred,
        };

        // The window host prepares source resources on its worker and publishes
        // placements under the source's 4 ms spawn budget. The actual scene is
        // already live for packet-place actor identities and their one driver.
        #[cfg(not(target_arch = "wasm32"))]
        if deferred {
            view.effects.set_source_origin(view.origin);
            view.effects.set_ground(view.rooms.ground_callback());
            view.set_client_camera(engine, view.options.anchor_wow, Quat::IDENTITY)?;
            view.publish_light(engine, 0.)?;
            return Ok(view);
        }

        let mut ground = view.options.anchor_wow[2];
        if let Some(global) = global {
            view.spawn_placement(
                engine,
                None,
                true,
                0,
                &global.model,
                global.position,
                global.rotation,
                1.,
                global.doodad_set,
                global.name_set,
                None,
            )?;
        } else {
            let locations = view.wanted_tiles(view.options.anchor_wow);
            ensure!(
                !locations.is_empty(),
                "no ADT tiles at the viewer anchor on {}",
                view.options.map
            );
            let tiles = view.read_missing_tiles(&locations);
            let shadows = adt_placement_shadows(&tiles);
            for (location, tile) in tiles {
                eprintln!(
                    "menilla load: tile {location:?} starting {:.2}s",
                    load_started.elapsed().as_secs_f32()
                );
                if let Some(height) = view.load_tile(engine, location, tile?, &shadows, true)? {
                    ground = height;
                }
                eprintln!(
                    "menilla load: tile {location:?} ready {:.2}s",
                    load_started.elapsed().as_secs_f32()
                );
            }
        }
        view.effects.set_source_origin(view.origin);
        eprintln!(
            "menilla load: preparing resident environment {:.2}s",
            load_started.elapsed().as_secs_f32()
        );
        view.rooms.rebuild()?;
        eprintln!(
            "menilla load: environment ready {:.2}s",
            load_started.elapsed().as_secs_f32()
        );
        view.effects.set_ground(view.rooms.ground_callback());
        if client_mode {
            view.set_client_camera(engine, view.options.anchor_wow, Quat::IDENTITY)?;
        } else {
            view.spawn_actor(engine, ground)?;
            view.rooms.set_entity(view.actor);
        }
        eprintln!(
            "menilla load: actor ready {:.2}s",
            load_started.elapsed().as_secs_f32()
        );
        view.atmosphere = Some(atmosphere::Atmosphere::load(
            engine,
            &mut view.chain,
            &view.options.map,
            view.rooms.source(),
            view.origin,
            view.lights.bindings(),
        )?);
        eprintln!(
            "menilla load: atmosphere ready {:.2}s",
            load_started.elapsed().as_secs_f32()
        );
        view.publish_light(engine, 0.)?;
        eprintln!(
            "menilla load: first source frame ready {:.2}s",
            load_started.elapsed().as_secs_f32()
        );
        if view.placement_profile.is_some() {
            eprintln!("WORLD_PLACEMENT_PROFILE {}", view.placement_profile());
        }
        view.refresh_stats();
        if client_mode {
            view.client_motion_collision_source(engine)?;
        }
        Ok(view)
    }

    pub fn chain(&self) -> &Chain {
        &self.chain
    }
    pub fn chain_mut(&mut self) -> &mut Chain {
        &mut self.chain
    }
    pub fn stats(&self) -> &WorldStats {
        &self.stats
    }
    pub fn map_directory(&self) -> &str {
        &self.options.map
    }
    pub fn camera_wow(&self) -> [f32; 3] {
        myth_to_wow(self.camera.position + self.origin)
    }
    pub fn model_path(&self) -> &str {
        self.models
            .get(&self.actor_key)
            .map_or("", |entry| entry.model.path.as_str())
    }
    pub fn animation_name(&self) -> &str {
        self.models
            .get(&self.actor_key)
            .and_then(|m| m.model.clips.get(self.animation_index))
            .map_or("bind pose", |c| c.name.as_str())
    }
    pub fn camera_node(&self) -> NodeHandle {
        self.camera.node
    }
    pub fn animation_count(&self) -> usize {
        self.models
            .get(&self.actor_key)
            .map_or(0, |entry| entry.model.clips.len())
    }

    pub fn fly(&mut self, engine: &mut Engine, input: FlyInput, dt: f32) {
        if let Some(scene) = engine.scene_manager.active_scene_mut() {
            self.camera.step(scene, input, dt);
        }
    }

    pub fn residency_key(&self) -> (u32, u32) {
        self.last_tile
    }
    /// The current resident publication, with independent per-UI query state.
    #[cfg(feature = "ui")]
    pub fn client_minimap_interior(&self) -> Option<ui::minimap::Interior> {
        let (epoch, source, prepared) = self.client_minimap_environment.as_ref()?;
        (*epoch == self.client_static_collision_revision
            && self
                .rooms
                .shared_source_snapshot()
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(source, current)))
        .then(|| prepared.instantiate())
    }
    pub fn environment_source(&self) -> &menilla_assets::environment_data::RegionEnvironment {
        self.rooms.source()
    }
    pub fn origin_wow(&self) -> [f32; 3] {
        myth_to_wow(self.origin)
    }
    pub fn ground_at_camera(&self) -> Option<f32> {
        self.rooms
            .ground_height(self.camera.position + self.origin)
            .map(|y| y - self.origin.y)
    }
    pub fn zone_glow(&self) -> Option<f32> {
        self.last_light.map(|l| l.zone_glow)
    }
    pub fn actor_model(&self) -> &PublishedModel {
        &self.models[&self.actor_key].model
    }
    pub fn model_effect_owners(&self) -> Vec<NodeHandle> {
        self.effects.owners()
    }
    pub fn camera_pose(&self) -> (Vec3, Quat) {
        (
            self.camera.position,
            Quat::from_euler(EulerRot::YXZ, self.camera.yaw, self.camera.pitch, 0.),
        )
    }
    pub fn set_weather(&mut self, kind: u32, grade: f32, instant: bool) {
        if let Some(atmosphere) = &mut self.atmosphere {
            atmosphere.weather.state.apply(
                environment::weather::WeatherKind::from_wire(kind),
                grade,
                instant,
                self.wall_seconds,
            );
        }
    }
    pub fn set_minute(&mut self, minute: u32) -> Result<()> {
        ensure!(minute < 1440, "minute must be 0..1439");
        self.options.minute = minute;
        self.world_time = None;
        Ok(())
    }
    /// Consume the session's already sampled clock; this never ticks or repairs it.
    pub fn set_world_time(&mut self, time: WorldTime) {
        self.world_time = Some(time);
    }
    /// The time sample used by the latest completed light publication.
    pub fn consumed_world_time(&self) -> Option<WorldTime> {
        self.consumed_world_time
    }
    pub fn resolved_lighting(
        &self,
    ) -> Option<&menilla_assets::model_lighting::ResolvedModelLighting> {
        self.last_light.as_ref()
    }
    pub fn environment_publication_diagnostics(&self, engine: &Engine) -> Option<Value> {
        Some(self.atmosphere.as_ref()?.publication_diagnostics(
            engine.scene_manager.get_scene(self.scene_handle)?,
            &engine.assets,
        ))
    }
    pub fn set_camera(
        &mut self,
        engine: &mut Engine,
        eye_wow: [f32; 3],
        yaw_pitch_degrees: [f32; 2],
    ) -> Result<()> {
        ensure!(
            eye_wow
                .iter()
                .chain(yaw_pitch_degrees.iter())
                .all(|v| v.is_finite()),
            "nonfinite camera pose"
        );
        self.camera.position = wow_to_myth(eye_wow) - self.origin;
        self.camera.yaw = yaw_pitch_degrees[0].to_radians();
        self.camera.pitch = yaw_pitch_degrees[1].to_radians().clamp(-1.54, 1.54);
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("viewer scene missing")?;
        scene
            .edit_node(self.camera.node)
            .set_position_vec(self.camera.position)
            .set_rotation(Quat::from_euler(
                EulerRot::YXZ,
                self.camera.yaw,
                self.camera.pitch,
                0.,
            ));
        self.publish_light(engine, 0.)
    }

    pub fn reset_camera(&mut self, engine: &mut Engine) {
        if let Some(scene) = engine.scene_manager.active_scene_mut() {
            self.camera.reset(scene);
        }
    }

    /// Before the single Engine update: stream, publish source light/material clocks.
    /// Bone sampling remains the engine's animation phase, never advanced twice here.
    pub fn update(&mut self, engine: &mut Engine, dt: f32) -> Result<()> {
        self.update_at(engine, dt, self.wall_seconds + f64::from(dt.max(0.)))
    }
    /// An interactive host supplies its real clock independently of any engine
    /// animation-step clamp. Headless callers use update's deterministic clock.
    pub fn update_at(&mut self, engine: &mut Engine, dt: f32, now: f64) -> Result<()> {
        self.update_at_with_weather(engine, dt, now, None)
    }

    /// A networked host supplies its process weather state after the packet and real-time tick.
    /// The standalone viewer leaves the sample absent and advances its own scripted weather.
    pub fn update_at_with_weather(
        &mut self,
        engine: &mut Engine,
        dt: f32,
        now: f64,
        weather: Option<&environment::weather::WeatherState>,
    ) -> Result<()> {
        ensure!(
            now.is_finite() && now >= self.wall_seconds,
            "nonmonotonic source wall clock"
        );
        ensure!(dt.is_finite() && dt >= 0., "invalid source frame delta");
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let actor_source_started = Instant::now();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let client_scales_started = Instant::now();
        self.tick_client_scales(engine, dt);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[3] = client_scales_started.elapsed();
        }
        // Weather's state clock remains Time<Real>. Light/fog chasing uses the
        // client's virtual delta, including its source maximum-frame clamp.
        let environment_dt = if self.client_external_clock {
            dt
        } else {
            (now - self.wall_seconds) as f32
        };
        self.wall_seconds = now;
        if !self.paused && !self.client_external_clock {
            self.seconds += f64::from(dt.max(0.));
        }
        self.scene_clock.set(self.seconds);
        self.tick_client_carrier_animations(engine);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let retired_actors_started = Instant::now();
        self.update_retired_client_actors(engine)?;
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[4] = retired_actors_started.elapsed();
        }
        if let Some(atmosphere) = &mut self.atmosphere {
            if let Some(weather) = weather {
                if self.source_config.weather_density != weather.weather_density {
                    self.source_config.weather_density = weather.weather_density;
                    atmosphere.set_source_config(self.source_config);
                }
                atmosphere.weather.state = *weather;
            } else {
                atmosphere.weather.tick(self.wall_seconds);
            }
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[0] = actor_source_started.elapsed();
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let stream_started = Instant::now();
        let focus = self.client_focus_wow.unwrap_or_else(|| self.camera_wow());
        let tile = benilla_formats::world_to_tile(focus[0], focus[1]);
        let window = self.source_window(focus);
        #[cfg(not(target_arch = "wasm32"))]
        let streaming = self.initial_load.is_none();
        #[cfg(target_arch = "wasm32")]
        let streaming = true;
        #[cfg(not(target_arch = "wasm32"))]
        if streaming && self.async_streaming && self.map_tiles.is_some() {
            self.tick_stream_load(engine, focus)?;
            self.last_tile = tile;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let streaming = streaming && !self.async_streaming;
        if streaming && (tile != self.last_tile || window != self.last_client_window) {
            if self.map_tiles.is_some() {
                self.stream(engine, focus)?;
            }
            self.last_tile = tile;
        }
        self.last_client_window = window;
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[1] = stream_started.elapsed();
        }
        self.publish_light(engine, environment_dt)?;
        Ok(())
    }

    pub fn update_timings(&self) -> [(&'static str, Duration); 5] {
        [
            ("rooms_sample", self.update_phase_times[0]),
            ("model_lighting", self.update_phase_times[1]),
            ("model_publication", self.update_phase_times[2]),
            ("policies_lights", self.update_phase_times[3]),
            ("atmosphere", self.update_phase_times[4]),
        ]
    }
    /// Additional coarse intervals nested in update_at; ordinary builds omit
    /// both the fields and clock reads. Existing model/light phases stay intact.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub fn diagnostic_update_timings(&self) -> [(&'static str, Duration); 16] {
        [
            (
                "world_actor_source_update",
                self.diagnostic_update_phase_times[0],
            ),
            ("world_stream_update", self.diagnostic_update_phase_times[1]),
            ("world_actor_lod", self.diagnostic_update_phase_times[2]),
            (
                "world_tick_client_scales",
                self.diagnostic_update_phase_times[3],
            ),
            (
                "world_retired_actor_update",
                self.diagnostic_update_phase_times[4],
            ),
            ("world_retired_arm", self.diagnostic_update_phase_times[5]),
            (
                "world_retired_constant_alpha",
                self.diagnostic_update_phase_times[6],
            ),
            (
                "world_retired_room_write",
                self.diagnostic_update_phase_times[7],
            ),
            (
                "actor_install_publication",
                self.diagnostic_update_phase_times[8],
            ),
            (
                "actor_install_instantiate",
                self.diagnostic_update_phase_times[9],
            ),
            (
                "actor_install_runtime_attach",
                self.diagnostic_update_phase_times[10],
            ),
            (
                "actor_install_equipment",
                self.diagnostic_update_phase_times[11],
            ),
            (
                "actor_install_source_animation",
                self.diagnostic_update_phase_times[12],
            ),
            (
                "actor_install_source_pose",
                self.diagnostic_update_phase_times[13],
            ),
            (
                "actor_install_effect_order",
                self.diagnostic_update_phase_times[14],
            ),
            (
                "actor_install_finalize",
                self.diagnostic_update_phase_times[15],
            ),
        ]
    }
    /// Opt-in cold-publication CPU probes; never a source clock or work gate.
    pub fn placement_profile(&self) -> serde_json::Value {
        json!(self.placement_profile)
    }
    fn placement_phase(&self) -> Option<Instant> {
        self.placement_profile.as_ref().map(|_| Instant::now())
    }
    fn placement_elapsed(&mut self, name: &'static str, started: Option<Instant>) {
        if let (Some(profile), Some(started)) = (&mut self.placement_profile, started) {
            let ms = started.elapsed().as_secs_f64() * 1000.;
            let entry = profile.entry(name).or_default();
            entry.0 += 1;
            entry.1 += ms;
            entry.2 = entry.2.max(ms);
        }
    }
    /// MENILLA_PROFILE=1 only. Per-binding probes add measurement overhead;
    /// they do not change the publication gates or any material sampling law.
    pub fn model_publication_profile(&self) -> Option<ModelPublicationProfile> {
        self.rooms.publication_profile()
    }

    /// Nested source-order CPU intervals; absent unless MENILLA_PROFILE=1 or
    /// MENILLA_RENDER_PROFILE=1. These are not per-binding publication probes.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub fn source_order_collect_diagnostics(
        &self,
    ) -> Option<runtime::source_order::SourceOrderCollectDiagnostics> {
        if !self.render_preparation_valid {
            return None;
        }
        Some(self.atmosphere.as_ref()?.source_order_collect_diagnostics())
    }

    pub fn source_order_timings(&self) -> Option<[(&'static str, Duration); 5]> {
        self.atmosphere.as_ref()?.source_order_timings()
    }

    /// Explicit initial-cover preparation of already resident retained GX only.
    /// Ordinary playing/bench composition does not request this work.
    pub fn request_resident_gx_prewarm(&mut self, region_budget: usize) {
        self.static_gx_pass.request_resident_prewarm(region_budget);
    }

    /// Initial native terrain may still be uploading behind the loading cover.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn initial_terrain_textures_pending(&self) -> bool {
        self.terrain_textures.is_pending()
    }

    /// Prepare the terrain contribution for a loading backdrop.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepare_initial_terrain_uploads(
        &mut self,
        assets: &myth::assets::AssetServer,
    ) -> terrain_textures::InitialTerrainUploads<'_> {
        terrain_textures::InitialTerrainUploads {
            prewarm: &mut self.terrain_textures,
            assets: assets.clone(),
        }
    }

    /// A loading backdrop can submit terrain uploads while the world is still publishing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wire_initial_terrain_textures<'a>(
        &'a mut self,
        graph: &mut myth::renderer::graph::core::RenderGraph<'a>,
        assets: &myth::assets::AssetServer,
    ) {
        self.terrain_textures.wire(graph, assets);
    }

    pub fn resident_gx_prewarm_status(&self) -> ResidentPrewarmStatus {
        self.static_gx_pass.resident_prewarm_status()
    }
    /// End the explicit request without evicting its normal resident GPU owners.
    /// Later streaming remains on its ordinary visibility-driven preparation.
    pub fn cancel_resident_gx_prewarm(&mut self) {
        self.static_gx_pass.cancel_resident_prewarm();
    }

    fn static_gx_stats(&self) -> Value {
        self.static_world.stats(self.static_gx_pass.stats())
    }

    /// CPU preparation for the last successful compose, in diagnostic builds
    /// or with MENILLA_RENDER_PROFILE=1. Excludes executing/submitting it.
    pub fn render_preparation_timings(&self) -> Option<[(&'static str, Duration); 3]> {
        (profile_render_preparation() && self.render_preparation_valid).then_some([
            ("compose_flush", self.render_preparation_phase_times[0]),
            (
                "static_world_prepare",
                self.render_preparation_phase_times[1],
            ),
            ("atmosphere_compose", self.render_preparation_phase_times[2]),
        ])
    }

    pub fn next_animation(&mut self, engine: &mut Engine) {
        let count = self.animation_count();
        if count > 0 {
            let _ = self.set_animation(engine, (self.animation_index + 1) % count);
        }
    }

    pub fn set_animation(&mut self, engine: &mut Engine, index: usize) -> Result<()> {
        let clip = self
            .models
            .get(&self.actor_key)
            .context("this world has no inspected actor")?
            .model
            .clips
            .get(index)
            .context("animation index out of range")?;
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("viewer scene is no longer active")?;
        let mixer = scene
            .animation_mixers
            .get_mut(self.actor)
            .context("actor has no animation mixer")?;
        mixer.stop_all();
        let control = mixer
            .action(&clip.name)
            .context("source clip is absent from actor mixer")?
            .set_loop_mode(if clip.looping {
                LoopMode::Loop
            } else {
                LoopMode::Once
            })
            .play();
        if self.paused {
            control.pause();
        }
        self.animation_index = index;
        Ok(())
    }

    pub fn set_paused(&mut self, engine: &mut Engine, paused: bool) {
        self.paused = paused;
        if let Some(scene) = engine.scene_manager.active_scene_mut() {
            // All residents pause, including animated props; no separate clock can
            // continue advancing while the viewer claims the source world is paused.
            for (_, mixer) in &mut scene.animation_mixers {
                let names: Vec<_> = mixer
                    .actions()
                    .filter(|(_, a)| a.enabled)
                    .map(|(_, a)| a.clip().name.clone())
                    .collect();
                for name in names {
                    if let Some(action) = mixer.action(&name) {
                        if paused {
                            action.pause();
                        } else {
                            action.resume();
                        }
                    }
                }
            }
        }
    }

    pub fn audit(&self, engine: &Engine) -> Value {
        let scene = engine.scene_manager.active_scene();
        let actor = scene.and_then(|s| s.node(self.actor));
        let action = scene
            .and_then(|s| s.animation_mixers.get(self.actor))
            .and_then(|m| m.get_action(self.animation_name()));
        let mut actor_nodes = Vec::new();
        let mut pending = vec![self.actor];
        if let Some(scene) = scene {
            while let Some(handle) = pending.pop() {
                if let Some(node) = scene.node(handle) {
                    pending.extend_from_slice(node.children());
                    if scene
                        .name(handle)
                        .is_some_and(|name| name.starts_with("m2_bone_"))
                    {
                        actor_nodes.push(handle);
                    }
                }
            }
            actor_nodes.sort_by_key(|&handle| {
                scene
                    .name(handle)
                    .and_then(|name| name.strip_prefix("m2_bone_"))
                    .and_then(|index| index.parse::<usize>().ok())
                    .unwrap_or(usize::MAX)
            });
        }
        let joints: Vec<_> = actor_nodes.into_iter().take(32).filter_map(|handle| {
            scene?.node(handle).map(|node| json!({"name":scene.and_then(|s|s.name(handle)),
                "translation":node.transform.position.to_array(),"rotation":node.transform.rotation.to_array()}))
        }).collect();
        let mut audit = json!({"backend":"Myth", "map":self.options.map,"map_id":self.map_id,
            "camera_wow":self.camera_wow(),"source_origin":self.origin.to_array(),
            "model":self.model_path(),"animation":self.animation_name(),
            "animation_time":action.map(|a| a.time),"paused":self.paused,"source_seconds":self.seconds,"environment_seconds":self.wall_seconds,
            "actor_position":actor.map(|n| n.transform.position.to_array()),"joints":joints,
            "resident_tiles":self.stats.tiles,"terrain_chunks":self.stats.terrain_chunks,
            "doodads":self.stats.doodads,"wmos":self.stats.wmos,"models":self.stats.models,
            "actor_clips":self.stats.actor_clips,"actor_drawable_batches":self.stats.actor_drawable_batches,
            "unique_resident_models":self.stats.unique_resident_models,
            "geometry_free_models":self.stats.geometry_free_models,
            "pending_particle_emitter_defs":self.stats.pending_particle_emitter_defs,
            "pending_ribbon_emitter_defs":self.stats.pending_ribbon_emitter_defs,
            "pending_emitter_count_basis":"definition counts, once per distinct case-insensitive source path among resident published models; not instances or running particles",
            "particle_renderer_connected":true,"ribbon_renderer_connected":true,
            "environment_samples":inspection::environment_samples(self.rooms.source()),"rooms":self.rooms.stats(),
            "effects":self.effects.stats(),"environment":self.atmosphere.as_ref().map(|a|a.audit()),
            "actor_body_claim":format!("{:?}",self.rooms.body_claim(self.actor)),"actor_light":format!("{:?}",self.rooms.entity_light(self.actor)),
            "camera_room":self.rooms.verdict().map(|v|json!({"claim":v.claim.map(|c|json!({"placement":c.room.instance.0,"group":c.room.group,"exterior_visible":c.exterior_visible})),"liquid":format!("{:?}",v.liquid.submersion),"liquid_depth":v.liquid.depth,"eye_z":v.liquid.eye_z,"visible_groups":v.placements.iter().map(|p|p.visible.iter().filter(|v|**v).count()).sum::<usize>(),"total_groups":v.placements.iter().map(|p|p.visible.len()).sum::<usize>()})),
            "load_errors":self.stats.load_errors});
        audit["residency"] = self.residency_diagnostics();
        audit["world_time"] = self.consumed_world_time.map_or(
            Value::Null,
            |t| json!({"minute":t.minute,"minute_f":t.minute_f,"day":t.day,"live":t.live}),
        );
        audit["placement_publication_profile"] = self.placement_profile();
        audit["static_gx"] = self.static_gx_stats();
        audit["scene_work"] = scene.map_or(Value::Null, |s|json!({
            "nodes":s.nodes.len(),"skins":s.skins.len(),"skeletons":s.skeleton_pool.len(),
            "mixers":s.animation_mixers.len(),
            "pose_enabled_mixers":s.animation_mixers.iter().filter(|(_,m)|m.pose_evaluation_enabled()).count(),
            "behaviors":s.behavior_instances().len(),
            "enabled_behaviors":s.behavior_instances().filter(|b|b.metadata().enabled).count(),
        }));
        audit
    }

    fn publish_light(&mut self, engine: &mut Engine, dt: f32) -> Result<()> {
        environment::ffx::configure_source_view(engine);
        let scene = engine
            .scene_manager
            .active_scene()
            .context("viewer scene missing")?;
        let (transform, camera) = scene
            .main_camera_bundle()
            .context("viewer camera missing")?;
        let absolute = transform.position + self.origin;
        let clip = camera
            .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
                transform.rotation,
                absolute,
            ))
            .context("invalid source camera")?;
        let fov_y = camera.fov();
        let query = CameraQuery {
            eye_wow: myth_to_wow(absolute),
            rotation: transform.rotation,
            clip_from_world: clip,
            projection: CameraProjection::Perspective {
                fov_y,
                aspect: camera.aspect(),
                near: camera.near(),
            },
        };
        let phase = Instant::now();
        let verdict = self.rooms.update_camera(query)?;
        self.update_phase_times[0] = phase.elapsed();
        let phase = Instant::now();
        let camera_wow = query.eye_wow;
        let time = self.world_time.unwrap_or(WorldTime {
            minute: self.options.minute,
            minute_f: self.options.minute as f32,
            day: f64::from(self.options.minute) / 1440.,
            live: false,
        });
        let light = sample_model_lighting(
            &self.light_catalog,
            LightingSampleInput {
                map: self.map_id,
                camera_wow,
                minute: time.minute,
                minute_f: time.minute_f,
                submersion: verdict.liquid.submersion,
                eye_z: camera_wow[2],
                ghost: false,
                sky_density: self
                    .atmosphere
                    .as_ref()
                    .map_or(0., |a| a.weather.state.sky_density),
                farclip: self.source_config.farclip,
                wmo_fog_target: verdict.fog,
                delta_seconds: dt,
            },
            &mut self.wmo_fog,
        );
        self.last_light = Some(light);
        self.update_phase_times[1] = phase.elapsed();
        #[cfg(not(target_arch = "wasm32"))]
        let prepared_precipitation = self.publish_lighting_with_precipitation(
            engine, absolute, query.rotation, fov_y, dt, &light,
        )?;
        #[cfg(target_arch = "wasm32")]
        let prepared_precipitation = {
            self.publish_models_and_lights(engine, dt, &light)?;
            None
        };
        let phase = Instant::now();
        // Native skybox, liquid and FFX read source Time<Virtual>; weather's
        // state reads Time<Real>. The standalone viewer keeps its free environment.
        let animation_seconds = if self.client_external_clock {
            self.seconds
        } else {
            self.wall_seconds
        };
        if let Some(atmosphere) = &mut self.atmosphere {
            let ground = self
                .rooms
                .ground_query()
                .context("source ground unavailable")?;
            atmosphere.sync_world_time_with_precipitation(
                engine,
                self.rooms
                    .prepared()
                    .context("unprepared source environment")?,
                self.rooms.verdict().context("source camera unavailable")?,
                &self.light_catalog,
                self.map_id,
                time,
                self.wall_seconds,
                animation_seconds,
                dt,
                self.origin,
                &light,
                self.wmo_fog.t(),
                &ground,
                prepared_precipitation,
            )?;
        }
        self.update_phase_times[4] = phase.elapsed();
        if let Some(scene) = engine.scene_manager.active_scene_mut() {
            let color = light.sky.sky[2];
            scene.set_background_color(color[0], color[1], color[2]);
        }
        self.consumed_world_time = Some(time);
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn publish_lighting_with_precipitation(
        &mut self,
        engine: &mut Engine,
        absolute_eye: Vec3,
        rotation: Quat,
        fov_y: f32,
        dt: f32,
        light: &ResolvedModelLighting,
    ) -> Result<Option<environment::weather::PreparedPrecipitation>> {
        let work = if self.client_mode && self.client_external_clock {
            let verdict = self.rooms.verdict().context("source camera unavailable")?;
            self.rooms.ground_query().and_then(|ground| {
                self.atmosphere
                    .as_mut()?
                    .take_active_precipitation(self.origin, absolute_eye, verdict, self.wall_seconds, dt)
                    .map(|precipitation| (ground, precipitation))
            })
        } else {
            None
        };
        let Some((ground, precipitation)) = work else {
            self.publish_models_and_lights(engine, dt, light)?;
            return Ok(None);
        };
        // Room/actor/light publication does not replace the camera or source
        // ground captured above. The worker touches only precipitation state.
        let mut prepared = None;
        let published = rayon::in_place_scope(|scope| {
            scope.spawn(|_| {
                prepared = Some(precipitation.prepare(
                    rotation, fov_y, Vec3::from_array(light.scene_fog.color),
                    &|point, drop| ground.cast_down(point, drop),
                ));
            });
            self.publish_models_and_lights(engine, dt, light)
        });
        let (simulation, geometry) = prepared.expect("scoped precipitation task completed");
        self.atmosphere.as_mut().unwrap().restore_precipitation(simulation);
        published?;
        Ok(Some(geometry))
    }

    fn publish_models_and_lights(
        &mut self,
        engine: &mut Engine,
        dt: f32,
        light: &ResolvedModelLighting,
    ) -> Result<()> {
        let phase = Instant::now();
        if let Some(scene) = engine.scene_manager.active_scene_mut() {
            self.rooms
                .publish_models(scene, self.origin, dt, &mut self.lights, light)?;
        }
        self.update_phase_times[2] = phase.elapsed();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let actor_lod_started = Instant::now();
        self.update_client_actor_lod(engine, dt)?;
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[2] = actor_lod_started.elapsed();
        }
        let phase = Instant::now();
        self.effects.set_room_policies(&self.rooms);
        self.lights.publish_frame(
            &ModelLightHeader::pack(light, true),
            self.camera.position + self.origin,
            self.rooms.point_lights(),
        )?;
        self.update_phase_times[3] = phase.elapsed();
        Ok(())
    }

    fn prepared_wmo(
        &mut self,
        path: &str,
    ) -> Result<std::sync::Arc<menilla_assets::scene::PreparedWmo>> {
        let key = path.to_ascii_lowercase();
        if let Some(error) = self.model_failures.get(&key) {
            anyhow::bail!("{error}");
        }
        if let Some(prepared) = self.wmo_sources.get(&key) {
            return Ok(prepared.clone());
        }
        let prepared = std::sync::Arc::new(menilla_assets::scene::PreparedWmo::read_permissive(
            &mut self.chain,
            path,
        )?);
        self.wmo_sources.insert(key, prepared.clone());
        Ok(prepared)
    }

    fn model(
        &mut self,
        engine: &Engine,
        path: &str,
        key: &str,
        skins: &[Option<String>],
        placed_doodad: bool,
    ) -> Result<PrefabHandle> {
        if let Some(error) = self.model_failures.get(key) {
            anyhow::bail!("{error}");
        }
        if !self.models.contains_key(key) {
            let model = if path.to_ascii_lowercase().ends_with(".wmo") {
                let prepared = self.prepared_wmo(path)?;
                menilla_assets::publish_prepared_wmo(
                    &self.chain,
                    &prepared,
                    &engine.assets,
                    Some(self.lights.bindings()),
                    placed_doodad,
                )
            } else {
                let load = if placed_doodad {
                    menilla_assets::load_doodad_model_with_lighting
                } else {
                    menilla_assets::load_model_with_lighting
                };
                load(
                    &self.chain,
                    path,
                    &engine.assets,
                    skins,
                    Some(self.lights.bindings()),
                )
            }
            .with_context(|| format!("loading model {path}"))?;
            model.set_source_origin(&engine.assets, self.origin);
            self.effects.register_model(&mut self.chain, &model)?;
            self.rooms.register_m2(&self.chain, &model)?;
            self.models.insert(key.to_owned(), ModelEntry { model });
        }
        Ok(self.models[key].model.handle)
    }

    fn spawn_actor(&mut self, engine: &mut Engine, ground: f32) -> Result<()> {
        let (path, skins, scale, character) = if let Some(path) = &self.options.model {
            (path.clone(), vec![], 1., false)
        } else if let Some(id) = self.options.display_id {
            let creature = benilla_formats::load_creature_catalog(&mut self.chain)?
                .model(id)
                .with_context(|| format!("CreatureDisplayInfo {id} is absent"))?;
            (
                creature.model_path,
                creature.textures.to_vec(),
                creature.scale,
                false,
            )
        } else {
            (
                r"Character\Human\Male\HumanMale.mdx".to_owned(),
                vec![],
                1.,
                true,
            )
        };
        self.actor_key = format!("viewer_actor:{path}");
        if character {
            let model = menilla_assets::load_character_model(
                &mut self.chain,
                &path,
                &engine.assets,
                &menilla_assets::CharacterAppearance::default(),
                Some(self.lights.bindings()),
            )?;
            model.set_source_origin(&engine.assets, self.origin);
            self.effects.register_model(&mut self.chain, &model)?;
            self.rooms.register_m2(&self.chain, &model)?;
            self.models
                .insert(self.actor_key.clone(), ModelEntry { model });
        }
        let handle = self.model(engine, &path, &self.actor_key.clone(), &skins, false)?;
        let prefab = engine
            .assets
            .prefabs
            .get(handle)
            .context("actor prefab was not published")?;
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("viewer scene is no longer active")?;
        scene.remove_node(self.actor);
        self.actor = scene.instantiate(prefab.as_ref());
        self.attach_runtime(
            scene,
            &engine.assets,
            self.actor,
            &self.actor_key.clone(),
            ModelAnimationKind::Unit,
        )?;
        let mut at = self.options.anchor_wow;
        at[2] = ground;
        scene
            .edit_node(self.actor)
            .set_position_vec(wow_to_myth(at) - self.origin)
            .set_rotation(Quat::from_rotation_y(std::f32::consts::PI))
            .set_scale(scale);
        let model = &self.models[&self.actor_key].model;
        let height = ((model.bounds_max.y - model.bounds_min.y) * scale).max(1.);
        // A viewer with an inspected actor uses a close inspection framing. The
        // free-fly controls themselves retain upstream `worldview::fly` behavior.
        self.camera.set_initial(
            Vec3::new(
                0.,
                ground - self.options.anchor_wow[2] + height * 2.5,
                height * 3.5,
            ),
            scene,
        );
        if !model.clips.is_empty() {
            let idle = model
                .idle_sequence
                .and_then(|sequence| model.clips.iter().position(|c| c.sequence == sequence))
                .unwrap_or(0);
            self.set_animation(engine, idle)?;
        }
        Ok(())
    }

    fn read_missing_tiles(&mut self, locations: &[(u32, u32)]) -> Vec<DecodedTile> {
        locations.iter().copied().filter(|location| {
            !self.tiles.contains_key(location) && !self.failed_tiles.contains(location)
        }).map(|location| {
            let tile = benilla_formats::load_tile_mesh(
                &mut self.chain, &self.options.map, location.0, location.1,
            );
            (location, tile)
        }).collect()
    }

    fn load_tile(
        &mut self,
        engine: &mut Engine,
        location: (u32, u32),
        tile: TileMesh,
        shadows: &BTreeMap<(u32, u32), bool>,
        initial: bool,
    ) -> Result<Option<f32>> {
        let ground = benilla_formats::terrain_height_at(&tile.chunks, self.options.anchor_wow);
        let source = format!(
            "World\\Maps\\{0}\\{0}_{1}_{2}.adt",
            self.options.map, location.0, location.1
        );
        self.rooms.add_tile(&source, &tile.chunks);
        self.seed_client_sound_terrain(&source, &tile.chunks);
        let terrain = menilla_assets::publish_terrain_tile_cached(
            &mut self.chain,
            &tile.chunks,
            &source,
            &engine.assets,
            self.origin,
            self.lights.bindings(),
            &mut self.layer_cache,
        )?;
        let prefab = engine
            .assets
            .prefabs
            .get(terrain.handle)
            .context("terrain prefab was not published")?;
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("viewer scene is no longer active")?;
        let root = scene.instantiate(prefab.as_ref());
        self.rooms.bind_terrain(scene, &engine.assets, root);
        let mut objects = Vec::new();
        for doodad in tile.doodads {
            match self.spawn_placement(
                engine,
                Some(location),
                false,
                doodad.unique_id,
                &doodad.model,
                doodad.position,
                doodad.rotation,
                doodad.scale,
                0,
                0,
                shadows.get(&(doodad.position[0].to_bits(), doodad.position[1].to_bits())).copied(),
            ) {
                Ok(()) => objects.push((false, doodad.unique_id)),
                Err(error) => self.record_error(format!("MDDF {}: {error:#}", doodad.unique_id)),
            }
        }
        for wmo in tile.wmos {
            match self.spawn_placement(
                engine,
                Some(location),
                true,
                wmo.unique_id,
                &wmo.model,
                wmo.position,
                wmo.rotation,
                1.,
                wmo.doodad_set,
                wmo.name_set,
                None,
            ) {
                Ok(()) => objects.push((true, wmo.unique_id)),
                Err(error) => self.record_error(format!("MODF {}: {error:#}", wmo.unique_id)),
            }
        }
        self.tiles.insert(
            location,
            TileResident {
                root,
                _terrain: terrain,
                chunks: tile.chunks.len(),
                source,
                objects,
            },
        );
        if !initial {
            self.refresh_stats();
        }
        Ok(ground)
    }

    fn spawn_placement(
        &mut self,
        engine: &mut Engine,
        tile:Option<(u32,u32)>,
        wmo: bool,
        id: u32,
        path: &str,
        at: [f32; 3],
        rotation: [f32; 3],
        scale: f32,
        doodad_set: u16,
        name_set: u16,
        ground_shadow: Option<bool>,
    ) -> Result<()> {
        let Some(mut build) = self.begin_placement(
            engine, tile, wmo, id, path, at, rotation, scale, doodad_set, name_set, None, ground_shadow,
        )?
        else {
            return Ok(());
        };
        while !self.advance_placement(engine, &mut build)? {}
        self.finish_placement(build);
        Ok(())
    }

    fn begin_placement(
        &mut self,
        engine: &mut Engine,
        tile: Option<(u32,u32)>,
        wmo: bool,
        id: u32,
        path: &str,
        at: [f32; 3],
        rotation: [f32; 3],
        scale: f32,
        doodad_set: u16,
        name_set: u16,
        prepared_prop_lights: Option<interior::PreparedWmoPropLights>,
        ground_shadow: Option<bool>,
    ) -> Result<Option<PlacementBuild>> {
        let identity = (wmo, id);
        let placement_id = if self.map_tiles.is_none() {
            menilla_assets::environment_extract::GLOBAL_PLACEMENT
        } else {
            PlacementId(u64::from(id))
        };
        if let Some(existing) = self.placements.get_mut(&identity) {
            existing.holders += 1;
            return Ok(None);
        }
        let phase = self.placement_phase();
        // Complete fallible root-table reads before making a visible instance;
        // a bad WMO must not strand an unowned scene root on an error path.
        let mut selected = Vec::new();
        if wmo {
            let prepared = self.prepared_wmo(path)?;
            let root = &prepared.root;
            for set_index in [0, usize::from(doodad_set)] {
                if let Some(set) = root.doodad_sets().get(set_index) {
                    selected.extend((set.start..set.start.saturating_add(set.count)).filter_map(
                        |i| {
                            root.doodads()
                                .get(i as usize)
                                .cloned()
                                .map(|d| (i as usize, d))
                        },
                    ));
                }
                if doodad_set == 0 {
                    break;
                }
            }
        }
        self.placement_elapsed("root_source_tables", phase);
        let phase = self.placement_phase();
        if wmo {
            let prepared = self.prepared_wmo(path)?;
            if let Some(lights)=prepared_prop_lights {
                self.rooms.load_prepared_wmo_with_prop_lights(&prepared,placement_id,name_set,at,rotation,scale,lights)?;
            } else {
                self.rooms.load_prepared_wmo(&prepared,placement_id,name_set,at,rotation,scale)?;
            }
        }
        self.placement_elapsed("root_room_prop_lights", phase);
        let phase = self.placement_phase();
        let key = path.to_ascii_lowercase();
        self.model(engine, path, &key, &[], true)?;
        self.placement_elapsed("root_model_registration", phase);
        let phase = self.placement_phase();
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("viewer scene is no longer active")?;
        let adt_shade = (!wmo && tile.is_some()).then(|| {
            let shadowed = ground_shadow.unwrap_or_else(|| self.rooms.resident_adt_shadow(at));
            if shadowed { ShadeSelector::Shaded } else { ShadeSelector::Matte }
        });
        let cell_root=if !wmo {
            self.rooms.instantiate_native_cell_model(scene,&engine.assets,&self.models[&key].model,
                tile,at,rotation,scale,self.origin,self.lights.bindings(),adt_shade)?
        } else {None};
        let (root, instance_parts) = if let Some(root)=cell_root {(root,None)} else {
            self.models[&key].model.instantiate_for_runtime(scene,&engine.assets)?
        };
        let position = wow_to_myth(at);
        let orientation = coords::placement_rotation(rotation);
        scene
            .edit_node(root)
            .set_position_vec(position - self.origin)
            .set_rotation(orientation)
            .set_scale(scale);
        self.placement_elapsed("root_instantiate", phase);
        let phase = self.placement_phase();
        if cell_root.is_none() {
            let outdoor = (!wmo && tile.is_some() && scale.is_finite() && scale > 0.).then(|| {
                Affine3A::from_scale_rotation_translation(Vec3::splat(scale), orientation, position)
            });
            self.attach_runtime_inner(
                scene, &engine.assets, root, &key, ModelAnimationKind::PlacedDoodad,
                instance_parts, outdoor.zip(adt_shade),
            )?;
        }
        if let Some(shade) = adt_shade {
            self.rooms.set_adt_shade(root, shade);
        }
        if let Some(clip) = self.models[&key].model.idle_sequence.and_then(|sequence| {
            self.models[&key]
                .model
                .clips
                .iter()
                .find(|c| c.sequence == sequence)
        }) {
            if let Some(mixer) = scene.animation_mixers.get_mut(root) {
                mixer.action(&clip.name).map(|action| {
                    action
                        .set_loop_mode(if clip.looping {
                            LoopMode::Loop
                        } else {
                            LoopMode::Once
                        })
                        .play()
                });
            }
        }
        self.placement_elapsed("root_runtime", phase);
        let phase = self.placement_phase();
        if wmo {
            self.rooms.bind_model(
                scene,
                &engine.assets,
                root,
                &self.models[&key].model,
                Some(placement_id),
                None,
            )?;
        }
        self.placement_elapsed("root_room_bind", phase);
        let colliders = if wmo {
            Vec::new()
        } else {
            vec![(root, path.to_owned())]
        };
        let model_keys = vec![key];
        Ok(Some(PlacementBuild {
            identity,
            root,
            placement_id,
            source_transform: menilla_assets::environment_extract::source_transform(at, rotation, scale),
            model_keys,
            colliders,
            children: selected.into(),
        }))
    }

    fn advance_placement(
        &mut self,
        engine: &mut Engine,
        build: &mut PlacementBuild,
    ) -> Result<bool> {
        let Some((doodad_index, doodad)) = build.children.pop_front() else {
            return Ok(true);
        };
        let root = build.root;
        let placement_id = build.placement_id;
        let key = doodad.model.to_ascii_lowercase();
        let phase = self.placement_phase();
        if let Err(error) = self.model(engine, &doodad.model, &key, &[], true) {
            self.record_error(format!("MODD {}: {error:#}", doodad.model));
            return Ok(build.children.is_empty());
        }
        self.placement_elapsed("modd_model", phase);
        let phase = self.placement_phase();
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("viewer scene is no longer active")?;
        let (child, instance_parts) = match self.models[&key]
            .model
            .instantiate_for_runtime(scene, &engine.assets)
        {
            Ok(instance) => instance,
            Err(error) => {
                self.record_error(format!("MODD {}: {error:#}", doodad.model));
                return Ok(build.children.is_empty());
            }
        };
        scene.attach(child, root);
        self.placement_elapsed("modd_instantiate", phase);
        if let Err(error) = self.attach_runtime_with_parts(
            scene,
            &engine.assets,
            child,
            &key,
            ModelAnimationKind::PlacedDoodad,
            instance_parts,
        ) {
            self.record_error(format!("MODD {} runtime: {error:#}", doodad.model));
            return Ok(build.children.is_empty());
        }
        let phase = self.placement_phase();
        scene
            .edit_node(child)
            .set_position_vec(wow_to_myth(doodad.position))
            .set_rotation(coords::wow_rotation(doodad.orientation))
            .set_scale(doodad.scale);
        if let Some(clip) = self.models[&key].model.idle_sequence.and_then(|sequence| {
            self.models[&key]
                .model
                .clips
                .iter()
                .find(|c| c.sequence == sequence)
        }) {
            if let Some(mixer) = scene.animation_mixers.get_mut(child) {
                mixer.action(&clip.name).map(|action| {
                    action
                        .set_loop_mode(if clip.looping {
                            LoopMode::Loop
                        } else {
                            LoopMode::Once
                        })
                        .play()
                });
            }
        }
        let groups = self
            .rooms
            .source()
            .wmo_placements
            .iter()
            .find(|p| p.id == placement_id)
            .and_then(|p| self.rooms.source().wmo_models.get(p.model as usize))
            .and_then(|m| m.doodad_groups.get(doodad_index))
            .cloned()
            .unwrap_or_default();
        self.rooms.bind_model(
            scene,
            &engine.assets,
            child,
            &self.models[&key].model,
            Some(placement_id),
            Some(&groups),
        )?;
        self.rooms
            .bind_wmo_doodad(child, placement_id, doodad_index);
        self.rooms.group_static_wmo_doodad(
            scene, &engine.assets, child, self.origin, &self.lights.bindings(),
        );
        build.colliders.push((child, doodad.model.clone()));
        build.model_keys.push(key);
        self.placement_elapsed("modd_finish", phase);
        Ok(build.children.is_empty())
    }

    fn finish_placement(&mut self, build: PlacementBuild) {
        self.placements.insert(
            build.identity,
            PlacedObject {
                root: build.root,
                source_transform: build.source_transform,
                model_keys: build.model_keys,
                holders: 1,
                colliders: build.colliders,
            },
        );
    }

    /// First-published source SRT under the existing (WMO, unique-id) namespace.
    /// Duplicate tile holders keep the original owner; live scene edits cannot rewrite it.
    #[allow(dead_code)] // Source authority for census/adapters; no collector membership is added.
    pub(crate) fn source_placement_transform(
        &self,
        identity: (bool, u32),
    ) -> Option<menilla_assets::environment_data::SourceTransform> {
        self.placements.get(&identity).map(|placement| placement.source_transform)
    }

    fn stream(&mut self, engine: &mut Engine, eye: [f32; 3]) -> Result<()> {
        let mut wanted = self.wanted_tiles(eye);
        if wanted.is_empty() {
            return Ok(());
        }
        let previous_tiles: BTreeSet<_> = self.tiles.keys().copied().collect();
        self.prioritize_tiles(eye, &mut wanted);
        let mut load_failed = false;
        let tiles = self.read_missing_tiles(&wanted);
        let shadows = adt_placement_shadows(&tiles);
        for (location, tile) in tiles {
            if let Err(error) = tile.and_then(|tile| self.load_tile(engine, location, tile, &shadows, false)) {
                load_failed = true;
                self.record_error(format!("ADT {location:?}: {error:#}"));
            }
        }
        let removed: Vec<_> = self
            .tiles
            .keys()
            .filter(|&&key| !self.keeps_tile(eye, key))
            .copied()
            .collect();
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("viewer scene is no longer active")?;
        for key in removed {
            let tile = self.tiles.remove(&key).expect("resident tile");
            self.rooms.remove_tile(&tile.source);
            self.forget_client_sound_terrain(&tile.source);
            scene.remove_node(tile.root);
            for object in tile.objects {
                if let Some(placement) = self.placements.get_mut(&object) {
                    placement.holders -= 1;
                    if placement.holders == 0 {
                        self.rooms.remove_outdoor_placement(placement.root);
                        scene.remove_node(placement.root);
                        self.placements.remove(&object);
                        if object.0 {
                            self.rooms
                                .remove_placement(PlacementId(u64::from(object.1)));
                        }
                    }
                }
            }
        }
        if !load_failed && previous_tiles == self.tiles.keys().copied().collect() {
            return Ok(());
        }
        self.rooms.rebuild()?;
        self.collision_revision = self.collision_revision.wrapping_add(1);
        self.client_static_collision_revision =
            self.client_static_collision_revision.wrapping_add(1);
        self.effects.set_ground(self.rooms.ground_callback());
        if let Some(atmosphere) = &mut self.atmosphere {
            atmosphere.rebuild_liquid(
                engine,
                &mut self.chain,
                self.rooms.source(),
                self.origin,
                self.lights.bindings(),
            )?;
        }
        let mut used: BTreeSet<_> = self
            .placements
            .values()
            .flat_map(|p| p.model_keys.iter().cloned())
            .collect();
        used.insert(self.actor_key.clone());
        used.extend(
            self.client_actors
                .actors
                .values()
                .flat_map(|actor| {
                    actor.model_key.iter().map(String::as_str).chain(actor.mount_model_key())
                })
                .map(str::to_owned),
        );
        used.extend(self.client_actors.carrier_model_keys().map(str::to_owned));
        self.models.retain(|key, _| used.contains(key));
        let actors = &self.client_actors;
        self.wmo_sources
            .retain(|key, _| used.contains(key) || actors.owns_model(key));
        self.refresh_stats();
        Ok(())
    }

    fn record_error(&mut self, message: String) {
        eprintln!("menilla world: {message}");
        if self.stats.load_errors.len() < 128 && !self.stats.load_errors.contains(&message) {
            self.stats.load_errors.push(message);
        }
    }

    /// Failed wiring rolls back its scene subtree before optional-placement
    /// handling records the error and continues the tile transaction.
    fn attach_runtime(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        key: &str,
        kind: ModelAnimationKind,
    ) -> Result<()> {
        self.attach_runtime_inner(scene, assets, root, key, kind, None, None)
    }

    fn attach_runtime_with_parts(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        key: &str,
        kind: ModelAnimationKind,
        parts: Option<menilla_assets::ModelInstanceParts>,
    ) -> Result<()> {
        self.attach_runtime_inner(scene, assets, root, key, kind, parts, None)
    }

    fn attach_runtime_inner(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        key: &str,
        kind: ModelAnimationKind,
        parts: Option<menilla_assets::ModelInstanceParts>,
        outdoor: Option<(Affine3A, ShadeSelector)>,
    ) -> Result<()> {
        let admission = menilla_assets::InstanceAdmission::default();
        let phase = self.placement_phase();
        // Room publication selects the final pipeline after placement fade.
        let result = self.models[key]
            .model
            .attach_runtime_with_deferred_pipeline(
                scene,
                assets,
                root,
                self.camera.node,
                self.scene_clock.clone(),
                kind,
                admission.clone(),
            );
        if result.is_err() {
            scene.remove_node(root);
        }
        result?;
        self.placement_elapsed("model_runtime", phase);
        let phase = self.placement_phase();
        let model = &self.models[key].model;
        self.effects.attach(
            scene,
            root,
            self.camera.node,
            model,
            self.scene_clock.clone(),
            if matches!(kind, ModelAnimationKind::Unit) {
                OwnerKind::Model
            } else {
                OwnerKind::Doodad
            },
        )?;
        self.placement_elapsed("model_effects", phase);
        let phase = self.placement_phase();
        let model = &self.models[key].model;
        if let (Some((absolute, shade)), Some(exact)) = (outdoor, parts.as_ref()) {
            if self.rooms.try_bind_outdoor_placement(scene, assets, root, model, exact, absolute, shade) {
                self.placement_elapsed("model_rooms", phase);
                return Ok(());
            }
        }
        if let Some(parts) = parts {
            self.rooms
                .bind_model_with_parts(scene, assets, root, model, None, None, parts)?;
        } else {
            self.rooms
                .bind_model(scene, assets, root, model, None, None)?;
        }
        self.rooms.set_material_admission(root, admission);
        self.placement_elapsed("model_rooms", phase);
        Ok(())
    }

    /// After the single engine animation update, gather the current skeletons.
    pub fn prepare_render(&mut self, engine: &mut Engine) -> Result<()> {
        let scene = engine
            .scene_manager
            .active_scene()
            .context("viewer scene missing")?;
        let (transform, camera) = scene
            .main_camera_bundle()
            .context("viewer camera missing")?;
        let vp = camera
            .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
                transform.rotation,
                transform.position,
            ))
            .context("invalid effect camera")?;
        self.effects.prepare_frame(
            vp,
            transform.position,
            transform.position + transform.rotation * Vec3::NEG_Z,
            self.last_light.map(|l| {
                let mut header = ModelLightHeader::pack(&l, true);
                let points = menilla_assets::model_lighting::pack_point_lights(
                    &mut header,
                    self.camera.position + self.origin,
                    self.rooms.point_lights(),
                );
                SourceEffectFrame::new(header, points, self.origin)
            }),
        );
        Ok(())
    }
    pub fn compose<'a>(
        &'a mut self,
        engine: &'a mut Engine,
    ) -> Option<(
        myth::renderer::graph::FrameComposer<'a>,
        atmosphere::GammaGround,
    )> {
        self.compose_with_name_text(engine, None)
    }

    pub fn compose_with_name_text<'a>(
        &'a mut self,
        engine: &'a mut Engine,
        name_text: Option<menilla_assets::world_text::WorldTextDraw<'a>>,
    ) -> Option<(
        myth::renderer::graph::FrameComposer<'a>,
        atmosphere::GammaGround,
    )> {
        self.compose_with_world_labels(engine, [name_text, None])
    }

    pub fn compose_with_world_labels<'a>(
        &'a mut self,
        engine: &'a mut Engine,
        world_labels: [Option<menilla_assets::world_text::WorldTextDraw<'a>>; 2],
    ) -> Option<(
        myth::renderer::graph::FrameComposer<'a>,
        atmosphere::GammaGround,
    )> {
        self.prepare_composition(engine)?.compose(world_labels)
    }

    pub fn prepare_composition<'a>(
        &'a mut self,
        engine: &'a mut Engine,
    ) -> Option<PreparedWorldComposition<'a>> {
        self.render_preparation_valid = false;
        let profiling = profile_render_preparation();
        let cohort = {
            let scene = engine.scene_manager.active_scene_mut()?;
            let started = profiling.then(Instant::now);
            scene.flush_render_state();
            if let Some(started) = started {
                self.render_preparation_phase_times[0] = started.elapsed();
            }
            let started = profiling.then(Instant::now);
            let prewarming = self.static_gx_pass.prewarm_requested_for_scene(scene.id());
            let frame = self.static_world.extract(
                scene,
                &engine.assets,
                &self.rooms,
                self.origin,
                &self.lights.bindings(),
                prewarming,
            );
            let cohort = static_world::StaticWorldFrame::install(frame, &mut self.static_gx_pass);
            if let Some(started) = started {
                self.render_preparation_phase_times[1] = started.elapsed();
            }
            cohort
        };
        let atmosphere = self.atmosphere.as_mut()?;
        #[cfg(not(target_arch = "wasm32"))]
        let terrain_uploads = self.terrain_textures.is_pending().then(|| {
            terrain_textures::InitialTerrainUploads {
                prewarm: &mut self.terrain_textures,
                assets: engine.assets.clone(),
            }
        });
        let started = profiling.then(Instant::now);
        let atmosphere = atmosphere.prepare_composition(engine)?;
        let timing = started.map(|started| {
            (
                &mut self.render_preparation_phase_times[2],
                &mut self.render_preparation_valid,
                started.elapsed(),
            )
        });
        Some(PreparedWorldComposition {
            atmosphere,
            effects: &mut self.effects,
            retained: &mut self.static_gx_pass,
            cohort,
            #[cfg(not(target_arch = "wasm32"))]
            terrain_uploads,
            timing,
        })
    }
    pub fn take_model_events(&self) -> Vec<effects::ModelEffectEvent> {
        self.effects.take_events()
    }

    fn refresh_stats(&mut self) {
        self.stats.tiles = self.tiles.len();
        self.stats.terrain_chunks = self.tiles.values().map(|t| t.chunks).sum();
        self.stats.wmos = self.placements.keys().filter(|(wmo, _)| *wmo).count();
        self.stats.doodads = self.placements.keys().filter(|(wmo, _)| !*wmo).count();
        self.stats.models = self.models.len();
        self.stats.actor_clips = self
            .models
            .get(&self.actor_key)
            .map_or(0, |m| m.model.clips.len());
        self.stats.actor_drawable_batches = self
            .models
            .get(&self.actor_key)
            .map_or(0, |entry| entry.model.drawable_batches);
        let mut unique = BTreeSet::new();
        self.stats.geometry_free_models = 0;
        self.stats.pending_particle_emitter_defs = 0;
        self.stats.pending_ribbon_emitter_defs = 0;
        for entry in self.models.values() {
            if unique.insert(entry.model.path.to_ascii_lowercase()) {
                self.stats.geometry_free_models += usize::from(entry.model.drawable_batches == 0);
                self.stats.pending_particle_emitter_defs += entry.model.particle_emitters.len();
                self.stats.pending_ribbon_emitter_defs += entry.model.ribbon_emitters.len();
            }
        }
        self.stats.unique_resident_models = unique.len();
    }
}

fn profile_render_preparation() -> bool {
    // Reuse the existing three coarse compose probes for diagnostic clients;
    // this does not enable MENILLA_PROFILE's per-binding publication probes.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    {
        return true;
    }
    #[cfg(not(any(feature = "test-support", feature = "rdg-profile")))]
    {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ENABLED.get_or_init(|| std::env::var("MENILLA_RENDER_PROFILE").as_deref() == Ok("1"))
    }
}

/// The upstream map catalog exposes lookup but not enumeration. Read only its
/// record IDs through the unchanged DBC parser; all map semantics stay there.
fn map_ids(chain: &Chain) -> Result<Vec<u32>> {
    use benilla_dbc::{DbcParser, FieldType, Schema, SchemaField, Value};
    let bytes = chain.read(r"DBFilesClient\Map.dbc")?;
    let parser = DbcParser::parse(&mut Cursor::new(bytes.as_slice()))?;
    let mut schema = Schema::new("MapIdEnumeration");
    for field in 0..parser.header().field_count {
        schema.add_field(SchemaField::new(
            format!("column_{field}"),
            FieldType::UInt32,
        ));
    }
    let records = parser.with_schema(schema)?.parse_records()?;
    Ok(records
        .records()
        .iter()
        .filter_map(|record| match record.get_value(0) {
            Some(Value::UInt32(id)) => Some(*id),
            _ => None,
        })
        .collect())
}


impl WorldView {
    /// Native input owns &mut Engine before borrowing readonly query inputs.
    /// Restore unsupported edited logical cells first, so a legacy fallback
    /// never observes a meshless source root or an old empty traversal cache.
    pub fn prepare_native_cell_queries(&mut self,engine:&mut Engine)->Result<()> {
        if !self.rooms.has_native_cells() {return Ok(())}
        let scene=engine.scene_manager.get_scene_mut(self.scene_handle).context("native cell query scene removed")?;
        self.rooms.restore_native_cells_before_queries(scene,self.origin)
    }
}
