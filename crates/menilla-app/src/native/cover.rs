//! Pinned loading_screen.rs 0x406a60 viewport and 0x7ffd34 bar descriptors.
//! Art is latched until dismissal; a destination snap never resolves new art.
use anyhow::Result;
use benilla_formats::{Chain, LoadingScreenCatalog, MapCatalog};
use benilla_ui::script::BlendMode;
use menilla_assets::ui::{Draw, RenderData, TexturePixels, FULL_UV};
use myth::{
    assets::SceneHandle,
    prelude::Engine,
    renderer::{graph::FrameComposer, view::ViewInstance},
};

use std::time::Duration;

mod route;
mod tip;

// Deviation: after a long same-map reload, show progress while the original
// settle/input hold owns the scene. Quick teleports keep the original frame.
const NEAR_RELOAD_DELAY: Duration = Duration::from_millis(300);

pub(super) struct Cover {
    pub active: bool,
    pub presented: u32,
    pub ready_frames: u32,
    pub snapped: bool,
    pub displayed: f32,
    near_reload_started: Option<Duration>,
    near_reload_visible: bool,
    art_map: Option<u32>,
    art: Option<usize>,
    map_art_textures: std::collections::HashMap<u32, usize>,
    border: Option<usize>,
    fill: Option<usize>,
    routes: Option<route::Tables>,
    route_textures: Option<route::Textures>,
    active_route: Option<route::ActiveRoute>,
    route_attempted: bool,
    tip: tip::Tip,
    pub render: RenderData,
    textures: Vec<TexturePixels>,
    pointer_textures: std::collections::HashMap<String, usize>,
}

impl Cover {
    pub fn new(chain: &Chain) -> Self {
        let mut cover = Self {
            active: false,
            presented: 0,
            ready_frames: 0,
            snapped: false,
            displayed: 0.,
            near_reload_started: None,
            near_reload_visible: false,
            art_map: None,
            art: None,
            map_art_textures: Default::default(),
            border: None,
            fill: None,
            routes: None,
            route_textures: None,
            active_route: None,
            route_attempted: false,
            tip: tip::Tip::default(),
            render: RenderData::default(),
            textures: vec![TexturePixels {
                wrap: false,
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
            }],
            pointer_textures: Default::default(),
        };
        cover.border = cover
            .texture(chain, r"Interface\Glues\LoadingBar\Loading-BarBorder.blp")
            .ok();
        cover.fill = cover
            .texture(chain, r"Interface\Glues\LoadingBar\Loading-BarFill.blp")
            .ok();
        cover
    }

    pub fn load_transport_routes(&mut self, chain: &mut Chain) {
        self.routes = route::Tables::load(chain).ok();
    }

    pub(super) fn load_game_tips(&mut self, chain: &mut Chain) {
        self.tip.load(chain);
    }

    /// Only the Connected edge reached from Glue selects a tip.
    pub(super) fn show_entry_tip(
        &mut self,
        chain: std::sync::Arc<Chain>,
        enabled: bool,
        new_character: bool,
        stored: i64,
    ) -> Option<u32> {
        self.tip.show(chain, enabled, new_character, stored)
    }

    #[cfg(test)]
    pub(super) fn shown_tip(&self) -> Option<&str> {
        self.tip.shown_text()
    }

    /// Take the leaving leg for the matched, ridden transport's taxi path.
    /// Call after raising the plain cover, which remains available on failure.
    pub fn show_transport_route(&mut self, chain: &Chain, taxi_path_id: u32, from_map: u32) {
        if !self.active || self.route_attempted {
            return;
        }
        self.route_attempted = true;
        let geometry = self
            .routes
            .as_ref()
            .and_then(|routes| routes.leaving(taxi_path_id, from_map));
        self.set_transport_route(chain, geometry);
    }

    pub(super) fn show_transport_leg(
        &mut self,
        chain: &Chain,
        maps: &MapCatalog,
        screens: &LoadingScreenCatalog,
        path: u32,
        leg: usize,
    ) {
        // 0x407de0 replaces the active route, or falls back to latched map art.
        self.raise(chain, maps, screens, self.art_map);
        self.snapped = true;
        let geometry = self
            .routes
            .as_ref()
            .and_then(|routes| routes.leg(path, leg));
        self.route_attempted = true;
        self.set_transport_route(chain, geometry);
    }

    fn set_transport_route(&mut self, chain: &Chain, geometry: Option<benilla_formats::Route>) {
        self.active_route = None;
        let Some(geometry) = geometry else { return };
        if self.route_textures.is_none() {
            self.route_textures = route::Textures::load(chain, &mut self.textures).ok();
        }
        if let Some(textures) = self.route_textures {
            self.art_map = None;
            self.art = None;
            self.active_route = Some(route::ActiveRoute { geometry, textures });
        }
    }

    #[cfg(test)]
    pub(super) fn showing_transport_route(&self) -> bool {
        self.active && self.active_route.is_some()
    }

    pub fn append_pointer(
        &mut self,
        pictures: &menilla_world::ui::cursor::stock::StockCursor,
        size: (u32, u32),
    ) {
        pictures.append_cover(
            &mut self.textures,
            &mut self.pointer_textures,
            &mut self.render,
            size,
        );
    }
    fn texture(&mut self, chain: &Chain, path: &str) -> Result<usize> {
        let index = self.textures.len();
        self.textures.push(read_texture(chain, path)?);
        Ok(index)
    }
    pub fn raise(
        &mut self,
        chain: &Chain,
        maps: &MapCatalog,
        screens: &LoadingScreenCatalog,
        map: Option<u32>,
    ) {
        self.end_near_reload();
        if !self.active {
            self.art_map = map;
            self.art = self.map_art(chain, maps, screens, map);
        }
        self.active = true;
        self.presented = 0;
        self.ready_frames = 0;
        self.snapped = false;
        self.displayed = 0.;
    }
    fn map_art(
        &mut self,
        chain: &Chain,
        maps: &MapCatalog,
        screens: &LoadingScreenCatalog,
        map: Option<u32>,
    ) -> Option<usize> {
        let id = maps.loading_screen_id(map?)?;
        if let Some(&art) = self.map_art_textures.get(&id) {
            return Some(art);
        }
        let art = self.texture(chain, screens.path(id)?).ok()?;
        self.map_art_textures.insert(id, art);
        Some(art)
    }

    pub(super) fn begin_near_reload(&mut self, now: Duration) {
        if !self.active {
            self.end_near_reload();
            self.near_reload_started = Some(now);
        }
    }

    pub(super) fn near_reload_due(&self, now: Duration) -> bool {
        self.near_reload_started
            .is_some_and(|started| now.saturating_sub(started) >= NEAR_RELOAD_DELAY)
    }

    pub(super) fn show_near_reload(
        &mut self,
        chain: &Chain,
        maps: &MapCatalog,
        screens: &LoadingScreenCatalog,
        map: u32,
        [ready, total]: [usize; 2],
    ) {
        if !self.near_reload_visible {
            self.art = self.map_art(chain, maps, screens, Some(map));
            self.displayed = 0.;
            self.near_reload_visible = true;
        }
        if total > 0 {
            self.displayed = self.displayed.max((ready as f32 / total as f32).clamp(0., 1.));
        }
    }

    pub(super) fn end_near_reload(&mut self) {
        self.near_reload_started = None;
        if std::mem::take(&mut self.near_reload_visible) {
            self.art = None;
            self.displayed = 0.;
        }
    }

    #[cfg(test)]
    pub(super) fn near_reload_visible(&self) -> bool {
        self.near_reload_visible
    }

    pub fn dismiss(&mut self) {
        self.end_near_reload();
        self.active = false;
        self.art = None;
        self.tip.clear();
        self.active_route = None;
        self.route_attempted = false;
        self.presented = 0;
        self.ready_frames = 0;
    }
    pub fn prepare(&mut self, size: (u32, u32), widescreen: bool) {
        let (w, h) = (size.0 as f32, size.1 as f32);
        let a = if widescreen && w > 0. && h > 0. {
            0.75 * w / h
        } else {
            1.
        };
        let (aw, ah) = if a > 1. {
            (w / a, h)
        } else if a < 1. {
            (w, h * a)
        } else {
            (w, h)
        };
        let (x, y) = ((w - aw) * 0.5, (h - ah) * 0.5);
        let mut draws = vec![quad([0., 0., w, h], 0, size, false)];
        let mut font_uploads = Vec::new();
        if let Some(route) = &self.active_route {
            route.append_draws(&mut draws, [x, y, aw, ah], size, self.displayed);
        } else {
            if let Some(art) = self.art {
                draws.push(quad([x, y, aw, ah], art, size, false));
            }
            font_uploads = self.tip.append_draws(&mut draws, size, a, [x, y, x + aw, y + ah]);
            if let Some(border) = self.border {
                draws.push(quad(
                    [x + aw * 0.2, y + ah * 0.9, aw * 0.6, ah * 0.05],
                    border,
                    size,
                    true,
                ));
                if let Some(fill) = self.fill.filter(|_| self.displayed > 0.) {
                    draws.push(quad(
                        [
                            x + aw * 0.2375,
                            y + ah * 0.9125,
                            aw * 0.525 * self.displayed,
                            ah * 0.025,
                        ],
                        fill,
                        size,
                        true,
                    ));
                }
            }
        }
        self.render
            .publish_frame(&draws, &[], &self.textures, None, font_uploads);
    }
}

/// The full-screen cover is opaque. Render its black backdrop without extracting
/// the previous map or the new, partly published scene beneath it.
pub(super) fn compose_backdrop<'a>(
    engine: &'a mut Engine,
    scene: SceneHandle,
    view: &'a mut ViewInstance,
) -> Option<FrameComposer<'a>> {
    let time = engine.frame_time();
    let scene = engine.scene_manager.get_scene_mut(scene)?;
    menilla_world::presentation::SourceGammaPresentation::configure_tone_mapping(scene);
    let frame = scene.publish_frame();
    let source = frame.scene();
    let camera = source.active_camera?;
    let sample = source
        .cameras
        .get(camera)?
        .sample_for_world(&source.world_transform(camera)?)?;
    engine
        .renderer
        .begin_owned_view(frame, view, &sample, &engine.assets, time)
}

pub(super) fn uses_backdrop_view() -> bool {
    #[cfg(test)]
    {
        static CONTROL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // Run the legacy and isolated cover paths from the identical test binary.
        return *CONTROL
            .get_or_init(|| std::env::var_os("MENILLA_TEST_DRAW_COVERED_WORLD").is_none());
    }
    #[cfg(not(test))]
    true
}

fn read_texture(chain: &Chain, path: &str) -> Result<TexturePixels> {
    let decoded = benilla_blp::decode(&chain.read(path)?)?;
    let level = decoded.mips.into_iter().next().expect("BLP mip zero");
    Ok(TexturePixels {
        wrap: false,
        width: level.width,
        height: level.height,
        rgba: level.rgba,
    })
}

fn quad([x, y, w, h]: [f32; 4], texture: usize, size: (u32, u32), blend: bool) -> Draw {
    Draw {
        corners: [[x, y], [x + w, y], [x + w, y + h], [x, y + h]],
        uv: FULL_UV,
        colors: [[1.; 4]; 4],
        texture,
        blend: if blend {
            BlendMode::Blend
        } else {
            BlendMode::Disable
        },
        circular: false,
        desaturated: false,
        clip: [0., 0., size.0 as f32, size.1 as f32],
        circle_rect: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_transport_cover_draws_stock_route_and_reveals_ribbon() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = Chain::open(&data).unwrap();
        let maps = benilla_formats::load_map_catalog(&mut chain).unwrap();
        let screens = benilla_formats::load_loading_screens(&mut chain).unwrap();
        let mut cover = Cover::new(&chain);
        cover.load_transport_routes(&mut chain);
        let size = (1600, 900);

        cover.raise(&chain, &maps, &screens, Some(0));
        cover.prepare(size, true);
        let plain: Vec<_> = cover.render.draws.iter().map(|draw| draw.texture).collect();
        cover.show_transport_route(&chain, 241, 30);
        cover.prepare(size, true);
        assert_eq!(
            cover
                .render
                .draws
                .iter()
                .map(|draw| draw.texture)
                .collect::<Vec<_>>(),
            plain,
            "a map the ship never leaves keeps the plain cover"
        );
        cover.dismiss();

        cover.raise(&chain, &maps, &screens, Some(0));
        let textures_before = cover.textures.len();
        cover.show_transport_route(&chain, 241, 1);
        cover.prepare(size, true);
        let draws = &cover.render.draws;
        assert_eq!(
            draws.len(),
            1 + 12 + 1 + 2,
            "tiles, first ship, both markers"
        );
        assert_eq!(cover.textures.len(), textures_before + 13);
        for (i, draw) in draws[1..13].iter().enumerate() {
            assert_eq!(draw.texture, textures_before + i + 1);
        }
        assert!(draws[13..]
            .iter()
            .all(|draw| draw.texture == textures_before));
        assert_eq!(draws[12].uv[2], [0.914_062_5, 0.609_375]);
        assert!((draws[1].corners[0][0] - 200.).abs() < 0.01);
        assert!((draws[12].corners[2][0] - 1400.).abs() < 0.01);
        assert!((draws[12].corners[2][1] - 900.).abs() < 0.01);
        let ratchet = draws[14].corners[0];
        let booty_bay = draws[15].corners[0];
        assert!(ratchet[0] < booty_bay[0] && ratchet[1] < booty_bay[1]);

        cover.displayed = 0.5;
        cover.prepare(size, true);
        let half = cover.render.draws.len() - 15;
        assert!(half > 1);
        cover.displayed = 1.;
        cover.prepare(size, true);
        let full = cover.render.draws.len() - 15;
        assert_eq!(half, full.div_ceil(2));

        cover.dismiss();
        cover.raise(&chain, &maps, &screens, Some(1));
        let reverse_texture_count = cover.textures.len();
        cover.show_transport_route(&chain, 241, 0);
        cover.prepare(size, true);
        assert_eq!(cover.textures.len(), reverse_texture_count);
        assert_eq!(cover.render.draws[1].texture, textures_before + 1);
        assert!(cover.render.draws[14].corners[0][0] > cover.render.draws[15].corners[0][0]);

        // A ship-tick edge selects its saved leg index and can replace the
        // pending-transfer route while that same cover is still active.
        let nodes = benilla_formats::load_taxi_path_nodes(&mut chain).unwrap();
        let legs = benilla_formats::TaxiLegTable::build(&nodes);
        cover.show_transport_leg(&chain, &maps, &screens, 241, legs.leg_from(241, 1).unwrap());
        assert!(cover.active && cover.snapped);
        cover.prepare(size, true);
        assert_eq!(cover.render.draws[14].corners[0], ratchet);
        assert_eq!(cover.render.draws[15].corners[0], booty_bay);
        cover.show_transport_leg(&chain, &maps, &screens, 241, usize::MAX);
        assert!(!cover.showing_transport_route());
        assert!(cover.art.is_none());

        cover.dismiss();
        cover.raise(&chain, &maps, &screens, Some(0));
        let previous_art = cover.art;
        cover.dismiss();
        cover.show_transport_leg(&chain, &maps, &screens, 241, usize::MAX);
        assert_eq!(cover.art.is_some(), previous_art.is_some());
        assert_eq!(cover.art_map, Some(0));
    }
}
