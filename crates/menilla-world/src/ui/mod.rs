//! Native stock FrameXML host. The upstream VM owns layout, focus and painter order;
//! this module supplies MPQ, input, font metrics and Myth GPU IO. See ui/PROVENANCE.json.
use anyhow::{Context, Result};
use benilla_formats::Chain;
use menilla_assets::addon_files::AddonFiles;
use benilla_ui::script::{
    BlendMode, ExtractedQuad, MusicRequest, QuadContent, ScriptCall, ScriptValue, SoundRequest,
    TexCoords, UiScript, UnitState, ZoneTexts,
};
use myth::{
    egui::egui,
    math::{Vec2, Vec3},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use winit::event::WindowEvent;
pub mod glue_catalog;
#[cfg(test)]
mod glue_tests;
pub mod item_link;
pub mod nameplates;
pub mod notifications;
pub mod source_config;
pub mod world_hover;
use source_config::{SourceUiConfig, UiScreen};
mod addon_texture;
mod draw;
pub mod files;
mod portraits;
pub use draw::character_preview_rect;
pub mod gpu;
mod input;
pub mod minimap;
mod pane_scene;
mod movie;
mod timings;
pub use crate::presentation::preview;
pub use input::ClipboardRequest;
pub use menilla_assets::ui::source_models;
pub use menilla_assets::ui::source_text;
pub use menilla_assets::ui::source_texture;
use menilla_assets::ui::{
    CHARACTER_PREVIEW_TEXTURE, COOLDOWN, FONT_ATLAS_TEXTURE, FULL_UV, MINIMAP_COMPOSITE_TEXTURE,
    PLAYER_PORTRAIT_TEXTURE, TARGET_PORTRAIT_TEXTURE,
};
pub use timings::UiFrameWork;
pub type ViewerUi = StockUi<ViewerHost>;
pub use menilla_assets::ui::{Draw, TexturePixels};
pub use menilla_assets::DecodedTexture;
/// External verbs use the original synchronous call seam. The viewer records
/// unavailable session requests instead of injecting Lua stubs or gameplay rules.
#[derive(Default)]
pub struct ViewerHost {
    source: nameplates::SourceHostState,
    unavailable: HashSet<String>,
    calls: u64,
}
impl benilla_ui::script::CallHost for ViewerHost {
    fn apply(
        &mut self,
        _script: &mut UiScript,
        call: ScriptCall,
    ) -> Option<benilla_ui::script::CallTail> {
        self.calls += 1;
        if self.source.apply(&call) {
            return Some(Box::new(|_| {}));
        }
        self.unavailable.insert(format!("{call:?}"));
        None
    }
}
/// Application-owned synchronous WoW verbs and their diagnostic counters.
pub trait UiHost: benilla_ui::script::CallHost {
    fn source_state(&self) -> &nameplates::SourceHostState;
    fn source_state_mut(&mut self) -> &mut nameplates::SourceHostState;
    fn diagnostics(&self) -> serde_json::Value;
    fn addon_files(&self) -> AddonFiles {
        AddonFiles::default()
    }
}
impl UiHost for ViewerHost {
    fn source_state(&self) -> &nameplates::SourceHostState {
        &self.source
    }
    fn source_state_mut(&mut self) -> &mut nameplates::SourceHostState {
        &mut self.source
    }
    fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"calls":self.calls,"unavailable_requests":self.unavailable})
    }
}
/// Read-only world facts; no shared application/gameplay crate is needed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewerWorld {
    pub map_directory: String,
    pub wow_position: [f32; 3],
    pub facing: f32,
    pub player: Option<UnitState>,
    pub target: Option<UnitState>,
    pub zone: ZoneTexts,
}
#[derive(Default)]
pub struct MinimapCatalog {
    entries: HashMap<String, String>,
}
impl MinimapCatalog {
    fn load(chain: &Chain) -> Result<Self> {
        let bytes = chain.read(r"textures\Minimap\md5translate.trs")?;
        let mut entries = HashMap::new();
        // Unchanged minimap_translate::parse_trs law, over immutable shared Chain reads.
        for raw in String::from_utf8_lossy(&bytes).split('\n') {
            let line = raw.trim_end_matches('\r').trim();
            if line.is_empty() || line.starts_with("dir:") {
                continue;
            }
            if let Some((l, r)) = line.split_once('\t') {
                entries.insert(l.to_ascii_lowercase(), r.to_string());
            }
        }
        Ok(Self { entries })
    }
    pub fn get(&self, path: &str) -> Option<&str> {
        self.entries
            .get(&path.to_ascii_lowercase())
            .map(String::as_str)
    }
}
pub struct StockUi<H: UiHost = ViewerHost> {
    frame_profile: timings::UiFrameProfile,
    chain: Arc<Chain>,
    addon_files: AddonFiles,
    pub script: UiScript,
    pub host: H,
    pub size: (u32, u32),
    visible: bool,
    render_frame_only: Option<String>,
    pub textures: Vec<TexturePixels>,
    pub texture_ids: HashMap<String, usize>,
    pub missing: HashSet<String>,
    pub font_atlas: source_text::UiFontAtlas,
    font_paint: draw::FontStringPaint,
    font_dpi: f32,
    source_config: Option<SourceUiConfig>,
    nameplates: nameplates::Nameplates,
    world_hover: world_hover::WorldHover,
    source_display: Option<(u32, u32)>,
    ui_auto_scale_cache: Option<(u32, u32)>,
    model_cache: HashMap<String, Option<Arc<source_models::Model>>>,
    character_pane_sizes: HashMap<benilla_ui::widget::FrameHandle, [u32; 2]>,
    dressup_panes: Vec<Option<benilla_ui::widget::FrameHandle>>,
    pane_scenes: HashMap<benilla_ui::widget::FrameHandle, pane_scene::PaneScene>,
    movie_images: movie::Images,
    model_requests: Vec<source_models::Request>,
    portrait_requests: Vec<String>,
    portrait_sources: HashMap<String, portraits::PortraitSource>,
    pub draws: Vec<Draw>,
    world_text: Vec<Draw>,
    host_pointer: Option<Draw>,
    pub pointer_regions: Vec<egui::Rect>,
    input: input::InputFeed,
    pub player_portrait_ready: bool,
    pub target_portrait_ready: bool,
    pub character_rect: Option<egui::Rect>,
    /// Fraction of an external character pane reserved by application content.
    pub character_reserved_fraction: f32,
    pub minimap_catalog: MinimapCatalog,
    pub minimap_tiles: HashMap<String, Option<usize>>,
    pub minimap_directory: String,
    pub minimap_interior: minimap::Interior,
    pub minimap_draws: Vec<Draw>,
    pub minimap_feet: Vec3,
    pub player: Vec2,
    pub map_origin: [f32; 2],
    pub facing: f32,
    /// A native session feeds both map arrows before the UI tick. The viewer supplies its own pose.
    viewer_minimap_facing: bool,
    pub map_markers: Vec<(Vec2, u32, [f32; 4])>,
    /// Absolute WoW positions in the four party slots and pet slot (object-icon atlas cell 4).
    pub minimap_group_points: [Option<[f32; 2]>; benilla_ui::widget::MINIMAP_GROUP_ARROWS],
    world: ViewerWorld,
    pub loaded_files: usize,
    pub loaded_frames: usize,
    pub errors: Vec<String>,
    load_warnings: Vec<String>,
    pub render: gpu::RenderData,
    paint: gpu::UiPaintPublisher,
    status: String,
    glue: bool,
    external_glue_scene: bool,
    validation_probe: Option<serde_json::Value>,
}
impl StockUi<ViewerHost> {
    pub fn new(chain: Arc<Chain>, width: f32, height: f32) -> Result<Self> {
        Self::new_with_world(chain, width, height, ViewerWorld::default())
    }
    pub fn new_with_world(
        chain: Arc<Chain>,
        width: f32,
        height: f32,
        world: ViewerWorld,
    ) -> Result<Self> {
        Self::open(chain, width, height, false, world)
    }
    /// The install's distinct GlueXML VM, with its upstream API surface.
    pub fn new_glue(chain: Arc<Chain>, width: f32, height: f32) -> Result<Self> {
        Self::open(chain, width, height, true, ViewerWorld::default())
    }
    fn open(
        chain: Arc<Chain>,
        width: f32,
        height: f32,
        glue: bool,
        world: ViewerWorld,
    ) -> Result<Self> {
        Self::open_shared(
            chain,
            width,
            height,
            glue,
            false,
            true,
            world,
            ViewerHost::default(),
            None,
            |_, _| Ok(()),
            |_, _| Ok(()),
        )
    }
}
impl<H: UiHost> StockUi<H> {
    /// Load the install's original GlueXML with an application-owned session.
    /// The callbacks have the same order as `load_with_host`; the first may
    /// seat a `GlueHost` and source catalogs before any XML OnLoad runs. The
    /// second runs before the source FRAMES_LOADED event. No account or
    /// networking policy is supplied by this renderer.
    pub fn load_glue_with_host(
        chain: Arc<Chain>,
        width: f32,
        height: f32,
        host: H,
        font_atlas: source_text::UiFontAtlas,
        prepare: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
        after_files: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
    ) -> Result<Self> {
        Self::open_shared(
            chain,
            width,
            height,
            true,
            false,
            true,
            ViewerWorld::default(),
            host,
            Some(font_atlas),
            prepare,
            after_files,
        )
    }
    /// Load GlueXML whose perspective scene belongs to the application's source
    /// scene renderer. Ownership is installed before the first UI batch rebuild;
    /// the caller must render `UiScript::glue_scene()` through that scene renderer.
    pub fn load_glue_with_external_scene(
        chain: Arc<Chain>,
        width: f32,
        height: f32,
        host: H,
        font_atlas: source_text::UiFontAtlas,
        prepare: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
        after_files: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
    ) -> Result<Self> {
        Self::open_shared(
            chain,
            width,
            height,
            true,
            true,
            true,
            ViewerWorld::default(),
            host,
            Some(font_atlas),
            prepare,
            after_files,
        )
    }
    /// Load the same unmodified stock files for a custom application. Read-only game facts
    /// and CVar overrides are installed before files; the application's addon runs after files
    /// and before the source login event burst. There is only one Lua VM and renderer host.
    pub fn load_with_host(
        chain: Arc<Chain>,
        width: f32,
        height: f32,
        host: H,
        font_atlas: source_text::UiFontAtlas,
        prepare: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
        after_files: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
    ) -> Result<Self> {
        Self::open_shared(
            chain,
            width,
            height,
            false,
            false,
            true,
            ViewerWorld::default(),
            host,
            Some(font_atlas),
            prepare,
            after_files,
        )
    }
    /// Load only the real world interface files for an application-owned entry.
    /// No viewer units, VARIABLES_LOADED, PLAYER_LOGIN or PLAYER_ENTERING_WORLD
    /// are injected. The application reads its saved state after files, fires
    /// VARIABLES_LOADED, arms login, then runs arrival from the real self create.
    pub fn load_world_files_with_host(
        chain: Arc<Chain>,
        width: f32,
        height: f32,
        host: H,
        font_atlas: source_text::UiFontAtlas,
        prepare: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
        after_files: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
    ) -> Result<Self> {
        Self::open_shared(
            chain,
            width,
            height,
            false,
            false,
            false,
            ViewerWorld::default(),
            host,
            Some(font_atlas),
            prepare,
            after_files,
        )
    }
    fn open_shared(
        chain: Arc<Chain>,
        width: f32,
        height: f32,
        glue: bool,
        external_glue_scene: bool,
        viewer_load_tail: bool,
        world: ViewerWorld,
        mut host: H,
        font_atlas: Option<source_text::UiFontAtlas>,
        prepare: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
        after_files: impl FnOnce(&mut UiScript, &mut H) -> Result<()>,
    ) -> Result<Self> {
        let size = (width.max(1.) as u32, height.max(1.) as u32);
        let mut script = if glue {
            UiScript::new_glue()?
        } else {
            UiScript::new()?
        };
        script.set_locale(chain.locale().index());
        script.set_window_size(width, height);
        let mode = benilla_ui::script::ScreenResolution {
            width: size.0,
            height: size.1,
        };
        script.set_screen_resolutions(vec![mode], Some(mode));
        if !glue && viewer_load_tail {
            script.set_unit("player", world.player.clone());
            script.set_unit("target", world.target.clone());
            script.set_zone_texts(world.zone.clone());
            script.set_minimap_player(Some((world.wow_position[0], world.wow_position[1])));
        }
        let font_atlas = match font_atlas {
            Some(atlas) => atlas,
            None => source_text::load_chain(chain.clone())?,
        };
        let addon_files = host.addon_files();
        font_atlas.bind_addon_files(addon_files.clone());
        script.set_text_measurer(Box::new(source_text::AtlasMeasurer::new(
            font_atlas.engine(),
            height.max(1.) / 768.,
        )));
        let probe = chain.clone();
        let texture_files = addon_files.clone();
        let texture_probe = addon_texture::Probe::default();
        script.set_texture_probe(Box::new(move |p| {
            if AddonFiles::is_addon_path(p) {
                texture_probe.found(&probe, &texture_files, p)
            } else {
                texture_path(&probe, p).is_some()
            }
        }));
        let probe = chain.clone();
        let font_files = addon_files.clone();
        script.set_font_probe(Box::new(move |p| font_files.contains_font(&probe, p)));
        script.register_cvars(
            include_str!("../../../../reference/cvars.tsv")
                .lines()
                .skip(1)
                .filter_map(|line| {
                    let f: Vec<_> = line.split('\t').collect();
                    (f.len() > 4 && f[3] != "?").then(|| (f[1], f[3]))
                }),
        );
        if !glue {
            // The source tooltip walks localized DBC rows in file order, excluding hidden races.
            let races = benilla_formats::load_chr_races(&chain)
                .context("loading stock item requirement race names")?;
            let classes = benilla_formats::load_chr_classes(&chain)
                .context("loading stock item requirement class names")?;
            script.set_item_req_names(
                races
                    .visible_in_file_order()
                    .into_iter()
                    .map(|(id, name)| (id, name.to_owned()))
                    .collect(),
                classes
                    .in_file_order()
                    .into_iter()
                    .map(|(id, name)| (id, name.to_owned()))
                    .collect(),
            );
        }
        prepare(&mut script, &mut host)?;
        let model = source_models::Model::load(&chain)?;
        if !glue {
            script.set_model_facts(COOLDOWN, model.facts.clone());
        }
        let base = if glue {
            r"Interface\GlueXML"
        } else {
            r"Interface\FrameXML"
        };
        let toc_path = format!("{base}\\{}.toc", if glue { "GlueXML" } else { "FrameXML" });
        let stock_files = files::StockFiles::for_stock(chain.clone(), glue);
        let toc_bytes = stock_files
            .read_result(&toc_path)
            .with_context(|| format!("stock interface {toc_path}"))?;
        let toc = benilla_ui::toc::Toc::parse(&benilla_ui::source::decode(&toc_bytes));
        let (mut errors, mut warnings, mut files, mut frames) = (Vec::new(), Vec::new(), 0, 0);
        script.push_sound_suppression();
        for file in toc.files {
            let path = format!("{base}\\{file}");
            let bytes = match stock_files.read_result(&path) {
                Ok(b) => b,
                Err(e) => {
                    errors.push(format!("{path}: {e}"));
                    continue;
                }
            };
            files += 1;
            script.set_instruction_budget(50_000_000);
            if path.to_ascii_lowercase().ends_with(".lua") {
                if let Err(e) = script.hosted(&mut host, |s| {
                    s.run_chunk_named(&bytes, &format!("@{path}"))
                }) {
                    errors.push(format!("{path}: {e}"));
                }
            } else if path.to_ascii_lowercase().ends_with(".xml") {
                match benilla_ui::framexml::parse(&benilla_ui::source::decode(&bytes)) {
                    Ok(doc) => {
                        let report = script.hosted(&mut host, |s| {
                            benilla_ui::loader::load_in(s, &doc, &path.replace('\\', "/"), &|p| {
                                stock_files.read(p)
                            })
                        });
                        frames += report.frames;
                        errors.extend(report.errors.into_iter().map(|e| format!("{path}: {e}")));
                        errors.extend(
                            report
                                .missing_files
                                .into_iter()
                                .map(|p| format!("missing stock dependency {p}")),
                        );
                        warnings.extend(report.warnings);
                    }
                    Err(e) => errors.push(format!("{path}: {e}")),
                }
            }
        }
        if !glue {
            let path = r"Interface\FrameXML\Bindings.xml";
            match stock_files.read_result(path).and_then(|bytes| {
                Ok(benilla_ui::bindings_xml::parse(
                    &benilla_ui::source::decode(&bytes),
                )?)
            }) {
                Ok(bindings) => script.register_bindings(&bindings),
                Err(e) => errors.push(format!("{path}: {e}")),
            }
            if let Ok(bytes) = stock_files.read_result(r"WTF\DefaultBindings.wtf") {
                script.set_default_bindings(benilla_ui::script::keybind::parse_bindings_wtf(
                    &String::from_utf8_lossy(&bytes),
                ));
                // The source native load seeds only set 0 before its section
                // readers run. A pending account/character pair must leave the
                // live table empty until section 3 chooses it. The standalone
                // viewer retains its explicit no-account-data load tail.
                if viewer_load_tail {
                    script.load_binding_set(1);
                }
            } else {
                warnings.push(
                    "WTF\\DefaultBindings.wtf absent; source commands have no default bindings"
                        .into(),
                );
            }
            if viewer_load_tail {
                if let Err(e) =
                    script.hosted(&mut host, |s| s.run("UIParent_ManageFramePositions()"))
                {
                    errors.push(format!("stock managed positions: {e}"));
                }
            }
        }
        script.clear_instruction_budget();
        script.pop_sound_suppression();
        after_files(&mut script, &mut host)?;
        if glue {
            // Original glue build tail, benilla-app/ui_script/glue.rs::build_vm.
            script.hosted(&mut host, |s| s.fire_event("FRAMES_LOADED", vec![]));
        } else if viewer_load_tail {
            script.hosted(&mut host, |s| {
                s.fire_event("VARIABLES_LOADED", vec![]);
                // The source chat-cache burst is between VARIABLES_LOADED and
                // PLAYER_LOGIN, even with no saved cache. It seats stock RGBA,
                // fonts and message groups before any login handler prints.
                s.fire_event("UPDATE_CHAT_WINDOWS", vec![]);
                let renorm = |byte: u8| f64::from(byte as f32 * (1.0f32 / 255.0f32));
                for entry in s.chat_colors() {
                    s.fire_event(
                        "UPDATE_CHAT_COLOR",
                        vec![
                            ScriptValue::Str(entry.name),
                            ScriptValue::Number(renorm(entry.rgb[0])),
                            ScriptValue::Number(renorm(entry.rgb[1])),
                            ScriptValue::Number(renorm(entry.rgb[2])),
                        ],
                    );
                }
                s.fire_event("PLAYER_LOGIN", vec![]);
                s.fire_event("PLAYER_ENTERING_WORLD", vec![]);
            });
        }
        errors.extend(script.take_errors());
        let minimap_catalog = match MinimapCatalog::load(&chain) {
            Ok(c) => c,
            Err(e) => {
                errors.push(format!("minimap catalog: {e}"));
                Default::default()
            }
        };
        let mut ui = Self {
            frame_profile: Default::default(),
            chain,
            addon_files,
            script,
            host,
            size,
            visible: true,
            render_frame_only: None,
            textures: vec![TexturePixels {
                wrap: false,
                width: 1,
                height: 1,
                rgba: vec![255; 4],
            }],
            texture_ids: HashMap::new(),
            missing: HashSet::new(),
            font_atlas,
            font_paint: Default::default(),
            font_dpi: 1.,
            source_config: None,
            nameplates: Default::default(),
            world_hover: Default::default(),
            source_display: None,
            ui_auto_scale_cache: None,
            model_cache: HashMap::from([(benilla_ui::widget::model_key(COOLDOWN), Some(model))]),
            pane_scenes: HashMap::new(),
            character_pane_sizes: HashMap::new(),
            dressup_panes: Vec::new(),
            movie_images: Default::default(),
            model_requests: vec![],
            portrait_requests: Vec::new(),
            portrait_sources: HashMap::new(),
            draws: vec![],
            world_text: vec![],
            host_pointer: None,
            pointer_regions: vec![],
            input: Default::default(),
            player_portrait_ready: false,
            target_portrait_ready: false,
            character_rect: None,
            character_reserved_fraction: 0.,
            minimap_catalog,
            minimap_tiles: HashMap::new(),
            minimap_directory: world.map_directory.clone(),
            minimap_interior: Default::default(),
            minimap_draws: vec![],
            minimap_feet: Vec3::ZERO,
            player: Vec2::ZERO,
            map_origin: [world.wow_position[0], world.wow_position[1]],
            facing: world.facing,
            viewer_minimap_facing: viewer_load_tail,
            map_markers: Vec::new(),
            minimap_group_points: Default::default(),
            world,
            loaded_files: files,
            loaded_frames: frames,
            errors,
            load_warnings: warnings,
            render: Default::default(),
            paint: Default::default(),
            status: String::new(),
            glue,
            external_glue_scene,
            validation_probe: None,
        };
        ui.rebuild();
        for error in &ui.errors {
            eprintln!("menilla stock UI: {error}");
        }
        Ok(ui)
    }
    pub fn resize(&mut self, width: u32, height: u32) {
        self.size = (width.max(1), height.max(1));
        self.sync_source_cvars();
        let mode = benilla_ui::script::ScreenResolution {
            width: self.size.0,
            height: self.size.1,
        };
        self.script.set_screen_resolutions(vec![mode], Some(mode));
        self.seat_source_measurer();
        if !self.glue {
            let _ = self.script.hosted(&mut self.host, |s| {
                s.run("if UIParent_ManageFramePositions then UIParent_ManageFramePositions() end")
            });
        }
        self.rebuild();
    }
    /// Start font-cache maintenance when the caller supplies its own snapshot tick.
    pub fn begin_frame(&mut self) {
        self.frame_profile.begin_frame();
        self.sync_source_cvars();
        self.font_atlas.begin_frame(self.font_dpi);
    }
    /// CPU work since `begin_frame`, sampled only with `MENILLA_PROFILE=1`.
    /// `ui_rebuild` includes the other phases; overlapping stages must not be summed.
    /// Read after `prepare_render` to include this frame's final paint.
    pub fn frame_timings(&self) -> [(&'static str, std::time::Duration); 5] {
        self.frame_profile.timings()
    }
    pub fn frame_work(&self) -> UiFrameWork {
        self.frame_profile.work
    }
    /// The application draws the original login/select/create ModelFFX stage.
    /// Keep its native frame, input, camera facts and child controls, while
    /// omitting only that externally composed 3-D pane here.
    /// Other source model panes retain their ordinary renderer.
    pub fn set_external_glue_scene(&mut self, external: bool) {
        if self.external_glue_scene != external {
            self.external_glue_scene = external;
            self.rebuild();
        }
    }
    pub fn tick(&mut self, dt: f32) {
        self.tick_script(dt);
        self.rebuild();
    }
    fn tick_script(&mut self, dt: f32) {
        self.begin_frame();
        self.script.hosted(&mut self.host, |s| s.tick(dt));
        // Validation only: the real pet bar correctly hides its widgets when
        // this viewer has no pet. Reassert the explicit probe's visibility
        // after that tick; never replace the original update handler.
        if let Some(probe) = &self.validation_probe {
            let names = [
                probe["autocast"].as_str().unwrap_or(""),
                probe["cooldown"].as_str().unwrap_or(""),
            ];
            let command = names
                .into_iter()
                .map(|name| {
                    format!(
                        "local f=getglobal({}); if f then f:SetAlpha(1); f:Show() end;",
                        serde_json::to_string(name).expect("stock frame name")
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            if let Err(e) = self.script.hosted(&mut self.host, |s| s.run(&command)) {
                self.errors
                    .push(format!("injected model probe visibility: {e}"));
            }
        }
        self.errors.extend(self.script.take_errors());
    }
    /// The interface's source FrameStep is independent of a capped virtual
    /// physics step; a valid long main-thread stall reaches OnUpdate whole.
    pub fn tick_paced(&mut self, delta: std::time::Duration) {
        self.tick(delta.as_secs_f32());
    }
    /// Publish the interaction state and portrait demand used in this window
    /// update. `prepare_render` builds the draws with the final world and UI state.
    pub fn tick_before_render(&mut self, delta: std::time::Duration) {
        self.tick_script(delta.as_secs_f32());
        self.rebuild_draws(draw::DrawPass::Input);
    }
    /// An opaque loading layer still advances GetTime and queued events, but
    /// runs neither update/draw walk nor layout/hover rebuilding underneath it.
    /// The next uncovered tick receives only its own frame's elapsed time.
    pub fn tick_covered(&mut self, delta: std::time::Duration) {
        self.begin_frame();
        self.script.hosted(&mut self.host, |script| {
            script.tick_covered(delta.as_secs_f32())
        });
        self.errors.extend(self.script.take_errors());
    }
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            if !visible {
                self.script
                    .hosted(&mut self.host, |s| self.input.suspend(s));
            }
            self.rebuild();
        }
    }
    /// Restrict presentation to one named frame's directly owned regions.
    /// Scripts, inventory, visibility and the source widget tree are retained.
    pub fn set_render_frame_only(&mut self, frame: Option<&str>) {
        if self.render_frame_only.as_deref() != frame {
            self.render_frame_only = frame.map(str::to_owned);
            self.rebuild();
        }
    }
    pub fn on_event(&mut self, event: &WindowEvent, scale: f64) -> bool {
        self.on_event_with(event, scale, |script, host, dispatch| {
            script.hosted(host, dispatch)
        })
    }
    /// Lend a caller's scoped input audience alongside the original host. A
    /// native scene picker can borrow the actual scene for this OS record,
    /// without storing an engine pointer or replaying a later frame's hover.
    pub fn on_event_with(
        &mut self,
        event: &WindowEvent,
        scale: f64,
        run: impl FnOnce(&mut UiScript, &mut H, &mut dyn FnMut(&mut UiScript) -> bool) -> bool,
    ) -> bool {
        self.set_window_scale(scale);
        self.sync_source_cvars();
        if !self.visible {
            return false;
        }
        let input = &mut self.input;
        let size = self.size;
        let taken = run(&mut self.script, &mut self.host, &mut |script| {
            input.event(script, event, size)
        });
        self.errors.extend(self.script.take_errors());
        self.errors.extend(self.input.take_errors());
        if std::env::var_os("MENILLA_UI_INPUT_TRACE").is_some() {
            use winit::{
                event::{ElementState, MouseButton},
                keyboard::{KeyCode, PhysicalKey},
            };
            let edge = match event {
                WindowEvent::KeyboardInput { event, .. }
                    if event.physical_key == PhysicalKey::Code(KeyCode::KeyC) =>
                {
                    Some(if event.state == ElementState::Pressed {
                        "C down"
                    } else {
                        "C up"
                    })
                }
                WindowEvent::MouseInput {
                    state,
                    button: MouseButton::Left,
                    ..
                } => Some(if *state == ElementState::Pressed {
                    "Left down"
                } else {
                    "Left up"
                }),
                _ => None,
            };
            if let Some(edge) = edge {
                eprintln!(
                    "MENILLA_UI_INPUT {edge}: hit={:?} taken={taken} character={} focus={:?} errors={:?}",
                    self.input.hovered_name(&self.script),
                    self.script.frame_visible("CharacterFrame"),
                    self.script.focused_editbox_name(),
                    self.errors
                );
            }
        }
        taken
    }
    pub fn take_world_wheel(&mut self) -> i32 {
        self.input.take_world_wheel()
    }
    pub fn take_clipboard(&mut self) -> Vec<ClipboardRequest> {
        self.input.take_clipboard()
    }
    pub fn paste(&mut self, text: &str) -> bool {
        self.script.hosted(&mut self.host, |s| s.paste(text))
    }
    pub fn focused_editbox(&self) -> Option<String> {
        self.script.focused_editbox_name()
    }
    pub fn set_window_scale(&mut self, scale: f64) {
        let dpi = scale as f32;
        if dpi.is_finite() && dpi > 0. && (dpi - self.font_dpi).abs() > 1e-6 {
            self.font_dpi = dpi;
            self.font_atlas.begin_frame(dpi);
            self.seat_source_measurer();
        }
    }
    pub fn source_screen(&self) -> UiScreen {
        UiScreen::of(
            Vec2::new(self.size.0 as f32, self.size.1 as f32),
            SourceUiConfig::read(&self.script).widescreen,
        )
    }
    /// Shared source callback owner, without draining any CVar write queue.
    pub fn sync_source_cvars(&mut self) {
        let config = SourceUiConfig::read(&self.script);
        let screen = self.source_screen();
        let display = (
            (self.size.0 as f32 / self.font_dpi).round() as u32,
            (self.size.1 as f32 / self.font_dpi).round() as u32,
        );
        let first = self.source_config.is_none();
        let aspect_moved = self.script.set_screen_aspect(screen.aspect);
        let display_moved = self.source_display != Some(display) || aspect_moved;
        let mut applied = false;
        if !self.glue && first {
            applied =
                self.script
                    .seat_ui_scale(config.scale, display, &mut self.ui_auto_scale_cache);
        } else if !self.glue {
            if display_moved {
                applied = self
                    .script
                    .apply_ui_scale(display, &mut self.ui_auto_scale_cache);
            }
            if self
                .source_config
                .is_some_and(|previous| previous.scale != config.scale)
            {
                applied |= self.script.set_ui_scale(config.scale);
            }
        }
        if !self.glue && (aspect_moved || applied) {
            if let Err(error) = self
                .script
                .hosted(&mut self.host, |s| source_config::on_screen_resized(s))
            {
                self.errors.push(format!("UI screen resize: {error}"));
            }
        }
        self.source_config = Some(config);
        self.source_display = Some(display);
        self.input.reseat(self.size, config.widescreen);
    }
    fn text_seam(&self) -> f32 {
        self.size.1.max(1) as f32 / (768. * self.font_dpi)
    }
    fn seat_source_measurer(&mut self) {
        self.script
            .set_text_measurer(Box::new(source_text::AtlasMeasurer::new(
                self.font_atlas.engine(),
                self.text_seam(),
            )));
        self.script.invalidate_text_measures();
    }
    pub fn set_viewer_world(&mut self, world: ViewerWorld) {
        if self.glue {
            return;
        }
        if self.world.map_directory != world.map_directory {
            self.minimap_directory = world.map_directory.clone();
            self.minimap_tiles.clear();
        }
        self.map_origin = [world.wow_position[0], world.wow_position[1]];
        self.player = Vec2::ZERO;
        self.facing = world.facing;
        self.viewer_minimap_facing = true;
        self.script
            .set_minimap_player(Some((world.wow_position[0], world.wow_position[1])));
        self.script.set_minimap_player_facing(world.facing);
        let player_changed = self.world.player != world.player;
        let target_changed = self.world.target != world.target;
        let zone_changed = self.world.zone != world.zone;
        if player_changed {
            self.script.set_unit("player", world.player.clone());
        }
        if target_changed {
            self.script.set_unit("target", world.target.clone());
        }
        if zone_changed {
            self.script.set_zone_texts(world.zone.clone());
        }
        self.script.hosted(&mut self.host, |s| {
            if zone_changed {
                for e in [
                    "MINIMAP_ZONE_CHANGED",
                    "ZONE_CHANGED_NEW_AREA",
                    "ZONE_CHANGED",
                ] {
                    s.fire_event(e, vec![]);
                }
            }
            if player_changed {
                for e in [
                    "UNIT_NAME_UPDATE",
                    "UNIT_HEALTH",
                    "UNIT_MAXHEALTH",
                    "UNIT_DISPLAYPOWER",
                    "UNIT_MANA",
                    "UNIT_LEVEL",
                ] {
                    s.fire_event(e, vec![ScriptValue::Str("player".into())]);
                }
            }
            if target_changed {
                s.fire_event("PLAYER_TARGET_CHANGED", vec![]);
            }
        });
        self.world = world;
    }
    /// Source WMO geometry, never application-specific region IDs or rules.
    pub fn set_map_region(&mut self, region: &serde_json::Value) {
        self.map_origin = [
            region["center_wow"][0].as_f64().unwrap_or(0.) as f32,
            region["center_wow"][1].as_f64().unwrap_or(0.) as f32,
        ];
        self.minimap_directory = region["map_directory"].as_str().unwrap_or("").to_owned();
        self.minimap_tiles.clear();
        self.minimap_draws.clear();
        self.minimap_interior = match minimap::Interior::parse(region) {
            Ok(v) => v,
            Err(e) => {
                self.errors.push(format!("UI minimap: {e:#}"));
                Default::default()
            }
        };
    }
    pub fn set_minimap_environment(
        &mut self,
        environment: &menilla_assets::environment_data::RegionEnvironment,
        origin_wow: [f32; 3],
    ) -> Result<()> {
        self.minimap_interior = minimap::Interior::from_environment(environment, origin_wow)?;
        Ok(())
    }
    pub fn set_minimap_view(&mut self, local: [f32; 2], facing: f32, feet: Vec3, ground: f32) {
        self.player = Vec2::from_array(local);
        self.facing = facing;
        self.viewer_minimap_facing = true;
        self.set_minimap_feet(feet, ground);
    }
    pub fn suspend_input(&mut self) {
        self.script
            .hosted(&mut self.host, |script| self.input.suspend(script));
    }
    pub fn rebuild(&mut self) {
        self.rebuild_draws(draw::DrawPass::Paint);
    }
    pub fn pointer_regions(&self) -> Vec<egui::Rect> {
        let mut regions = self.pointer_regions.clone();
        if self.visible {
            regions.extend_from_slice(&self.nameplates.rects);
        }
        regions
    }
    pub fn hit_test_pixel(&self, pixel: [f32; 2]) -> bool {
        input::hit(&self.script, pixel, self.size)
    }
    pub fn texture_index(&self, path: &str) -> Option<usize> {
        self.texture_ids
            .get(&format!("0:{}", path.replace('/', "\\").to_lowercase()))
            .copied()
    }
    pub fn set_minimap_feet(&mut self, feet: Vec3, ground: f32) {
        self.minimap_feet = feet;
        let inside = self.minimap_interior.update(feet, ground);
        self.script.set_minimap_inside(inside);
    }
    pub fn set_player_portrait_ready(&mut self, ready: bool) {
        self.player_portrait_ready = ready;
    }
    pub fn set_target_portrait_ready(&mut self, ready: bool) {
        self.target_portrait_ready = ready;
    }
    pub fn character_preview_rect(&self) -> Option<egui::Rect> {
        self.character_rect
    }
    pub fn character_preview_facing(&self) -> f32 {
        self.script.model_pane_facing("CharacterModelFrame")
    }
    /// Explicit CLI-only injected validation. Existing stock widgets and their
    /// real methods are exercised; no substitute frame or Lua API is installed.
    pub fn probe_models(&mut self) -> Result<()> {
        self.script.hosted(&mut self.host,|s|s.run("assert(CharacterFrame and ShowUIPanel, 'stock CharacterFrame is absent'); ShowUIPanel(CharacterFrame)"))
            .context("injected probe: original ShowUIPanel(CharacterFrame)")?;
        let (autocast,cooldown)=self.script.hosted(&mut self.host,|s|s.eval::<(String,String)>(r#"
local names = {}
for name, object in pairs(getfenv(0)) do
    if type(name) == "string" and type(object) == "table" and type(object.GetModel) == "function" then
        local ok, path = pcall(object.GetModel, object)
        if ok and type(path) == "string" and string.find(string.lower(path), "ui%-autocastbutton") then
            table.insert(names, name)
        end
    end
end
table.sort(names)
assert(names[1], "stock AutoCast Model global is absent")
local autocast = getglobal(names[1])
autocast:SetParent(UIParent)
autocast:ClearAllPoints()
autocast:SetPoint("CENTER", UIParent, "CENTER", 100, 50)
autocast:SetWidth(96)
autocast:SetHeight(96)
autocast:SetSequence(0)
autocast:SetAlpha(1)
autocast:Show()
local cooldown = ActionButton1Cooldown
assert(cooldown and CooldownFrame_SetTimer, "stock ActionButton1Cooldown is absent")
cooldown:SetParent(UIParent)
cooldown:ClearAllPoints()
cooldown:SetPoint("CENTER", UIParent, "CENTER", 160, 50)
cooldown:SetWidth(96)
cooldown:SetHeight(96)
CooldownFrame_SetTimer(cooldown, math.max(GetTime(), 0.001), 30, 1)
cooldown:SetAlpha(1)
cooldown:Show()
return names[1], cooldown:GetName()
"#)).context("injected probe: existing stock AutoCast/Cooldown widgets")?;
        self.validation_probe = Some(
            serde_json::json!({"injected":true,"character":"CharacterFrame","autocast":autocast,"cooldown":cooldown,"purpose":"source widgets load/tick/painter/emitter GPU validation"}),
        );
        self.rebuild();
        self.errors.extend(self.script.take_errors());
        Ok(())
    }
    /// Same atlas, gamma target and painter order as FrameXML. World text is
    /// prepared after pose sampling, then prepended when the UI list rebuilds.
    pub fn prepare_combat_text(
        &mut self,
        text: &mut crate::presentation::combat_text::CombatText,
        view_projection: &myth::math::Mat4,
    ) {
        text.set_source_ui(&self.script);
        self.prepare_combat_text_quads(text, view_projection);
    }

    /// A native login-bound text owner reads only live options here; its word
    /// was resolved at the actual spawn, never prefetched by renderer prep.
    pub fn prepare_combat_text_bound(
        &mut self,
        text: &mut crate::presentation::combat_text::CombatText,
        view_projection: &myth::math::Mat4,
    ) {
        text.set_source_options(&self.script);
        self.prepare_combat_text_quads(text, view_projection);
    }

    fn prepare_combat_text_quads(
        &mut self,
        text: &mut crate::presentation::combat_text::CombatText,
        view_projection: &myth::math::Mat4,
    ) {
        let dpi = self.font_dpi;
        let size = Vec2::new(self.size.0 as f32, self.size.1 as f32) / dpi;
        let quads = text.quads(&mut self.font_atlas, view_projection, size, dpi);
        self.world_text = quads
            .into_iter()
            .map(|q| Draw {
                corners: [
                    [q.rect.min.x * dpi, q.rect.min.y * dpi],
                    [q.rect.max.x * dpi, q.rect.min.y * dpi],
                    [q.rect.max.x * dpi, q.rect.max.y * dpi],
                    [q.rect.min.x * dpi, q.rect.max.y * dpi],
                ],
                uv: q.uv.corners,
                colors: [q.color; 4],
                texture: if q.texture.is_some() {
                    FONT_ATLAS_TEXTURE
                } else {
                    0
                },
                blend: q.blend,
                circular: false,
                desaturated: false,
                clip: [0., 0., self.size.0 as f32, self.size.1 as f32],
                circle_rect: None,
            })
            .collect();
    }

    /// Read-only observation of the actual world-text append band.
    pub fn combat_text_quad_count(&self) -> usize {
        self.world_text.len()
    }

    pub fn combat_text_bounds(&self) -> Option<[f32; 4]> {
        self.world_text.iter().flat_map(|draw| draw.corners).fold(
            None::<[f32; 4]>,
            |bounds, [x, y]| {
                Some(match bounds {
                    None => [x, y, x, y],
                    Some([left, top, right, bottom]) => {
                        [left.min(x), top.min(y), right.max(x), bottom.max(y)]
                    }
                })
            },
        )
    }

    /// Retained private pane samples; a serial change identifies actual work.
    #[cfg(feature = "scene-profile")]
    pub fn scene_profiles(&self) -> Vec<serde_json::Value> {
        let mut samples: Vec<_> = self
            .pane_scenes
            .iter()
            .map(|(handle, scene)| {
                let mut sample = scene.scene_profile();
                sample["pane_handle"] = serde_json::json!(format!("{handle:?}"));
                sample
            })
            .collect();
        samples.sort_by_key(|s| s["scene_id"].as_u64());
        samples
    }
    pub fn prepare_render(&mut self, engine: &myth::prelude::Engine) {
        self.movie_images.sync(&self.script, &mut self.paint, &engine.renderer);
        self.rebuild();
        let panes = self.script.visible_model_panes();
        let models = self
            .model_requests
            .iter()
            .map(|request| {
                let pane = panes.iter().find(|pane| pane.handle == request.handle);
                let retained_view = pane
                    .filter(|_| request.model.scene_effects)
                    .and_then(|pane| {
                        let replace = self
                            .pane_scenes
                            .get(&request.handle)
                            .is_none_or(|s| !s.matches(&request.model.path));
                        if replace {
                            match pane_scene::PaneScene::load(
                                engine,
                                &self.chain,
                                &request.model.path,
                                request.size,
                            ) {
                                Ok(scene) => {
                                    self.pane_scenes.insert(request.handle, scene);
                                }
                                Err(e) => {
                                    let key = format!("pane scene {}", request.model.path);
                                    if self.missing.insert(key) {
                                        self.errors.push(format!(
                                            "source file pane {}: {e:#}",
                                            request.model.path
                                        ));
                                    }
                                    return None;
                                }
                            }
                        }
                        let scene = self.pane_scenes.get_mut(&request.handle)?;
                        match scene.render(engine, request, pane) {
                            Ok(view) => view,
                            Err(e) => {
                                self.errors.push(format!("source UI emitter pane: {e:#}"));
                                None
                            }
                        }
                    });
                let empty_frame = || source_models::Frame {
                    size: request.size,
                    batches: vec![],
                };
                let frame = match pane.map(|pane| request.model.frame(request, pane)).transpose() {
                    Ok(Some(frame)) => frame,
                    Ok(None) => empty_frame(),
                    Err(e) => {
                        self.errors.push(format!("source UI model: {e:#}"));
                        empty_frame()
                    }
                };
                menilla_assets::ui::gpu::UiModelPaint {
                    model: Arc::clone(&request.model),
                    frame,
                    retained_view,
                }
            })
            .collect();
        self.paint.set_models(models);
    }
    pub fn script_mut(&mut self) -> &mut UiScript {
        &mut self.script
    }
    pub fn extract(&self) -> Vec<ExtractedQuad> {
        self.script.extract()
    }
    pub fn take_sounds(&mut self) -> Vec<SoundRequest> {
        self.script.take_sounds()
    }
    pub fn take_music(&mut self) -> Vec<MusicRequest> {
        self.script.take_music()
    }
    pub fn errors(&self) -> &[String] {
        &self.errors
    }
    pub fn take_toggle_pause(&mut self) -> bool {
        false
    }
    pub fn set_status(&mut self, text: &str) -> Result<()> {
        self.status = text.into();
        Ok(())
    }
    pub fn hit_test(&self, pixel: [f32; 2]) -> bool {
        self.visible && input::hit(&self.script, pixel, self.size)
    }
    /// Headless/viewer automation enters the same VM mouse walk as native input.
    pub fn pointer_move(&mut self, pixel: [f32; 2]) -> bool {
        let p = self.ui_point(pixel);
        self.script
            .hosted(&mut self.host, |s| s.mouse_move(p[0], p[1]));
        self.hit_test(pixel)
    }
    pub fn pointer_button(&mut self, pixel: [f32; 2], button: &str, down: bool) -> bool {
        let p = self.ui_point(pixel);
        self.script
            .hosted(&mut self.host, |s| s.mouse_button(p[0], p[1], button, down))
    }
    pub fn key(&mut self, name: &str, down: bool) {
        self.script.hosted(&mut self.host, |s| {
            if down {
                s.key_down(name);
            } else {
                s.key_up(name);
            }
        });
    }
    fn ui_point(&self, p: [f32; 2]) -> [f32; 2] {
        let seam = self.size.1.max(1) as f32 / 768.;
        let p = self.source_screen().point(Vec2::from_array(p));
        [p.x / seam, 768. - p.y / seam]
    }
    // egui is the debug surface. Native input is dispatched once by on_event;
    // stock FrameXML pixels are composited by wire in source painter order.
    pub fn handle_input(&mut self, _ctx: &egui::Context) {}
    pub fn paint(&mut self, _ctx: &egui::Context) {}
    pub fn diagnostics(&self) -> serde_json::Value {
        let validation_state=self.validation_probe.as_ref().map(|probe|{
            let name=probe["autocast"].as_str().unwrap_or("");
            let query=format!("local f=getglobal({});return f:IsVisible() and true or false, f:IsShown() and true or false, f:GetWidth(), f:GetHeight(), f:GetAlpha(), f:GetModel()",serde_json::to_string(name).expect("stock frame name"));
            match self.script.eval::<(bool,bool,f32,f32,f32,Option<String>)>(&query){
                Ok((visible,shown,width,height,alpha,model))=>serde_json::json!({"frame":name,"visible":visible,"shown":shown,"width":width,"height":height,"alpha":alpha,"model":model,"visibility_after_source_tick":"explicit injected probe only"}),
                Err(e)=>serde_json::json!({"state_error":e.to_string()}),
            }
        });
        serde_json::json!({"source_environment":self.source_environment_config().diagnostics(),"nameplates":self.nameplates.diagnostics(),"source_cvars":SourceUiConfig::read(&self.script),"source_ui_size":self.source_screen().size.to_array(),"source_ui_stretch":self.source_screen().stretch,"backend":"Myth source FrameXML GPU","upstream":menilla_assets::upstream_revision(),"adapter_provenance":"Per-module source records; shared source revision does not imply complete backend parity","stock_files":self.loaded_files,"stock_frames":self.loaded_frames,"load_warnings":self.load_warnings,"errors":self.errors,"visible":self.visible,"glue":self.glue,"draws":self.draws.len(),"submitted_frames":self.render.submitted_frames(),"textures":self.textures.len(),"missing_textures":self.missing,"ui_calls":self.host.diagnostics()["calls"],"unavailable_requests":self.host.diagnostics()["unavailable_requests"],"source_gamma_blending":true,"source_fonts":true,"minimap":self.minimap_interior.evidence(),"model_backend":"source orthographic M2 file panes and independent actual-actor portrait/character views","status":self.status,"validation_probe":self.validation_probe,"validation_model_state":validation_state,"model_scenes":self.pane_scenes.values().map(|s|s.diagnostics()).collect::<Vec<_>>()})
    }
    fn push_texture(&mut self, width: u32, height: u32, rgba: Vec<u8>) -> usize {
        let id = self.textures.len();
        self.textures.push(TexturePixels {
            wrap: false,
            width,
            height,
            rgba,
        });
        id
    }
    fn load_model(&mut self, path: &str) -> Option<Arc<source_models::Model>> {
        let key = benilla_ui::widget::model_key(path);
        if let Some(asset) = self.model_cache.get(&key) {
            return asset.clone();
        }
        let asset = match source_models::Model::load_file(&self.chain, path) {
            Ok(model) => {
                self.script.set_model_facts(path, model.facts.clone());
                Some(model)
            }
            Err(e) => {
                self.errors.push(format!("stock UI model {path}: {e:#}"));
                None
            }
        };
        self.model_cache.insert(key, asset.clone());
        asset
    }
    fn minimap_mask_texture(&mut self) -> Option<usize> {
        self.minimap_art_texture(benilla_ui::widget::MinimapArtSlot::Mask)
    }
    fn minimap_art_texture(&mut self, slot: benilla_ui::widget::MinimapArtSlot) -> Option<usize> {
        let art = self.script.minimap_art(slot).map(|(_, art)| art);
        source_texture::minimap_art_texture(slot, art, self, Self::texture, |ui| {
            (&mut ui.textures, &mut ui.texture_ids)
        })
    }
    fn texture(&mut self, path: &str) -> Option<usize> {
        self.texture_wrapped(path, false)
    }
    fn texture_wrapped(&mut self, path: &str, wrap: bool) -> Option<usize> {
        let emblem_mask = benilla_ui::script::emblem_mask_path(path);
        let addon = emblem_mask.is_none() && AddonFiles::is_addon_path(path);
        let path_key = emblem_mask.unwrap_or(path).replace('/', "\\").to_lowercase();
        let key = if emblem_mask.is_some() {
            format!("emblem-mask:{path_key}")
        } else if addon {
            format!(
                "addon:{}:{}:{}",
                u8::from(wrap),
                u8::from(!path.contains('/')),
                addon_texture::stem(path),
            )
        } else {
            format!("{}:{path_key}", u8::from(wrap))
        };
        if let Some(id) = self.texture_ids.get(&key) {
            return Some(*id);
        }
        if self.missing.contains(&key) {
            return None;
        }
        let pixels = if addon {
            addon_texture::pixels(&self.chain, &self.addon_files, path)
        } else {
            let bytes = self
                .chain
                .read(&path_key)
                .or_else(|_| self.chain.read(&format!("{path_key}.blp")));
            bytes
                .ok()
                .and_then(|b| benilla_blp::decode(&b).ok())
                .and_then(|image| {
                    image
                        .mips
                        .into_iter()
                        .next()
                        .map(|mip| (mip.width, mip.height, mip.rgba))
                })
        };
        match pixels {
            Some((width, height, mut rgba)) => {
                if emblem_mask.is_some() {
                    for texel in rgba.chunks_exact_mut(4) {
                        texel[..3].fill(0xFF);
                    }
                }
                let id = self.push_texture(width, height, rgba);
                self.textures[id].wrap = wrap;
                self.texture_ids.insert(key, id);
                Some(id)
            }
            _ => {
                self.missing.insert(key);
                None
            }
        }
    }
}
fn texture_path(chain: &Chain, path: &str) -> Option<String> {
    let p = path.replace('/', "\\");
    if chain.contains(&p) {
        Some(p)
    } else {
        let p = format!("{p}.blp");
        chain.contains(&p).then_some(p)
    }
}

pub mod cursor;
