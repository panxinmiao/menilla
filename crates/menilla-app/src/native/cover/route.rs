//! Native binding of the pinned `loading_screen/route.rs` world-map layer.
use anyhow::Result;
use benilla_formats::{
    load_loading_screen_taxi_splines, load_taxi_path_nodes, load_world_map_continent_catalog,
    Chain, LoadingScreenTaxiSplines, Route, TaxiLegTable, WorldMapContinentCatalog,
};
use menilla_assets::ui::{Draw, TexturePixels};

use super::{quad, read_texture};

pub(super) struct Tables {
    legs: TaxiLegTable,
    splines: LoadingScreenTaxiSplines,
    continents: WorldMapContinentCatalog,
}

impl Tables {
    pub(super) fn load(chain: &mut Chain) -> Result<Self> {
        Ok(Self {
            legs: TaxiLegTable::build(&load_taxi_path_nodes(chain)?),
            splines: load_loading_screen_taxi_splines(chain)?,
            continents: load_world_map_continent_catalog(chain)?,
        })
    }

    pub(super) fn leaving(&self, path: u32, from_map: u32) -> Option<Route> {
        let leg = self.legs.leg_from(path, from_map)?;
        self.leg(path, leg)
    }

    pub(super) fn leg(&self, path: u32, leg: usize) -> Option<Route> {
        self.legs.route(path, leg, &self.splines, |map, x, y| {
            let continent = self.continents.get(map)?;
            // Pinned benilla-world map_proj::world_uv; 0x4a72b0 flips V for the
            // route's unit box (Y up).
            const TILE_YARDS: f32 = 533.333_3;
            const U_TILES: f32 = 62.625;
            const V_TILES: f32 = 41.75;
            const K_U: f32 = 1.0 / (U_TILES * TILE_YARDS);
            const K_V: f32 = 1.0 / (V_TILES * TILE_YARDS);
            let u = (continent.offset_x * (1.0 / U_TILES) + 0.5) - y * K_U * continent.scale;
            let v = (continent.offset_y * (1.0 / V_TILES) + 0.5) - x * K_V * continent.scale;
            Some([u, 1.0 - v])
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Textures {
    elements: usize,
    tiles: [usize; 12],
}

impl Textures {
    pub(super) fn load(chain: &Chain, cover_textures: &mut Vec<TexturePixels>) -> Result<Self> {
        let elements = cover_textures.len();
        let mut textures = vec![read_texture(
            chain,
            r"Interface\Glues\LoadingScreens\DynamicElements.blp",
        )?];
        for i in 1..=12 {
            textures.push(read_texture(
                chain,
                &format!(r"Interface\WorldMap\World\World{i}.blp"),
            )?);
        }
        // Publish only the complete texture set and reuse its stable slots on
        // later transfers. RenderData's owned texture list only grows.
        cover_textures.extend(textures);
        Ok(Self {
            elements,
            tiles: std::array::from_fn(|i| elements + i + 1),
        })
    }
}

pub(super) struct ActiveRoute {
    pub(super) geometry: Route,
    pub(super) textures: Textures,
}

impl ActiveRoute {
    pub(super) fn append_draws(
        &self,
        draws: &mut Vec<Draw>,
        [x, y, w, h]: [f32; 4],
        size: (u32, u32),
        displayed: f32,
    ) {
        for (i, texture) in self.textures.tiles.into_iter().enumerate() {
            let (left, top) = ((i % 4 * 256) as f32, (i / 4 * 256) as f32);
            // 0x4081e0: crop each 256-pixel tile to the 1002 × 668 sheet.
            let (tw, th) = ((1002. - left).min(256.), (668. - top).min(256.));
            let mut draw = quad(
                [
                    x + w * (left / 1002.),
                    y + h * (top / 668.),
                    w * (tw / 1002.),
                    h * (th / 668.),
                ],
                texture,
                size,
                false,
            );
            let (u, v) = (tw / 256., th / 256.);
            draw.uv = [[0., 0.], [u, 0.], [u, v], [0., v]];
            draws.push(draw);
        }
        let revealed = self.geometry.revealed(displayed);
        for q in self.geometry.ribbon[..revealed]
            .iter()
            .chain(&self.geometry.markers)
        {
            let mut draw = quad([0.; 4], self.textures.elements, size, true);
            // The solver emits LL, LR, UL, UR in Y-up strip order. UI quads
            // go clockwise from the top left with Y down.
            let vertices = [q[2], q[3], q[1], q[0]];
            draw.corners =
                vertices.map(|vertex| [x + w * vertex.pos[0], y + h * (1. - vertex.pos[1])]);
            draw.uv = vertices.map(|vertex| vertex.uv);
            draws.push(draw);
        }
    }
}
