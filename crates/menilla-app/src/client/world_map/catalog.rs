//! Static world-map catalogue and map projection at pinned Benilla 63167449.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{
    load_area_poi_catalog, load_world_map_area_catalog, load_world_map_continent_catalog,
    load_world_map_overlay_catalog, load_zone_map, AreaPoiCatalog, AreaTableCatalog, Chain,
    MapCatalog, WorldMapArea, WorldMapOverlayCatalog,
};
use benilla_ui::script::{
    WorldMapContinentView, WorldMapOverlayView, WorldMapSheetRow, WorldMapZoneView,
};

const TILE: f32 = 533.333_3;
const SPAN_U: f32 = 62.625;
const SPAN_V: f32 = 41.75;
type Rect = (f32, f32, f32, f32);

#[derive(Default)]
pub(in crate::client) struct Catalog {
    continents: Vec<(u32, WorldMapContinentView)>,
    direct: Vec<(u32, u32, WorldMapZoneView)>,
    pub(in crate::client) pois: Option<AreaPoiCatalog>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Selection {
    pub(super) zone: Option<(u32, u32)>,
    pub(super) direct: Option<u32>,
}

fn rect(area: &WorldMapArea) -> Rect {
    (area.loc_left, area.loc_right, area.loc_top, area.loc_bottom)
}

fn view(
    id: u32,
    area: &WorldMapArea,
    areas: &AreaTableCatalog,
    overlays: &WorldMapOverlayCatalog,
) -> WorldMapZoneView {
    WorldMapZoneView {
        name: areas.name(area.area_id).unwrap_or(&area.name).to_owned(),
        map_file: area.name.clone(),
        area_id: area.area_id,
        loc_rect: rect(area),
        overlays: overlays
            .for_area(id)
            .iter()
            .map(|overlay| WorldMapOverlayView {
                texture: format!(r"Interface\WorldMap\{}\{}", area.name, overlay.texture_name),
                width: overlay.texture_width,
                height: overlay.texture_height,
                offset_x: overlay.offset_x,
                offset_y: overlay.offset_y,
                explore_bits: overlay
                    .area_id
                    .iter()
                    .filter(|&&id| id != 0)
                    .filter_map(|&id| areas.get(id).map(|row| row.explore_flag))
                    .collect(),
                hit_rect: (
                    overlay.hit_rect_top,
                    overlay.hit_rect_left,
                    overlay.hit_rect_bottom,
                    overlay.hit_rect_right,
                ),
                area_name: areas.name(overlay.area_id[0]).map(str::to_owned),
            })
            .collect(),
    }
}

impl Catalog {
    pub(in crate::client) fn load(
        chain: &mut Chain,
        areas: &AreaTableCatalog,
        maps: Option<&MapCatalog>,
    ) -> anyhow::Result<Self> {
        let rows = load_world_map_area_catalog(chain)?;
        let overlays = load_world_map_overlay_catalog(chain)?;
        let sheets = load_world_map_continent_catalog(chain)
            .inspect_err(|error| log::warn!("WorldMapContinent: {error:#}"))
            .ok();
        let mut continents = Vec::new();
        // Area 0 rows supply the 1-based continent indices in DBC file order.
        for (_, continent) in rows.iter().filter(|(_, row)| row.area_id == 0) {
            let map = continent.map_id;
            let mut zones: Vec<_> = rows
                .iter()
                .filter(|(_, row)| row.map_id == map && row.area_id != 0)
                .map(|(id, row)| view(id, row, areas, &overlays))
                .collect();
            zones.sort_by_cached_key(|zone| zone.name.to_lowercase());
            let sheet =
                sheets
                    .as_ref()
                    .and_then(|sheets| sheets.get(map))
                    .map(|s| WorldMapSheetRow {
                        tiles: (
                            s.left_boundary,
                            s.right_boundary,
                            s.top_boundary,
                            s.bottom_boundary,
                        ),
                        offset: (s.offset_x, s.offset_y),
                        scale: s.scale,
                    });
            let zone_grid = match load_zone_map(chain, &continent.name) {
                Ok(grid) => grid
                    .iter()
                    .map(|&area| {
                        // 0x4a6070 remaps the bitmap through one AreaTable parent hop.
                        let parent = areas
                            .get(area)
                            .map(|r| r.zone_id)
                            .filter(|&parent| parent != 0)
                            .unwrap_or(area);
                        zones
                            .iter()
                            .position(|zone| zone.area_id == parent)
                            .map_or(0, |i| i as u16 + 1)
                    })
                    .collect(),
                Err(error) => {
                    log::warn!(
                        "world map: no zone bitmap for {}: {error:#}",
                        continent.name
                    );
                    Vec::new()
                }
            };
            continents.push((
                map,
                WorldMapContinentView {
                    name: maps
                        .and_then(|maps| maps.name(map))
                        .unwrap_or(&continent.name)
                        .to_owned(),
                    map_file: continent.name.clone(),
                    world_rect: sheet.as_ref().map_or((0., 0., 0., 0.), sheet_rect),
                    loc_rect: rect(continent),
                    sheet,
                    zone_grid,
                    zones,
                },
            ));
        }
        let direct = rows
            .iter()
            .filter(|(_, row)| row.area_id != 0 && rows.continent(row.map_id).is_none())
            .map(|(id, row)| (id, row.map_id, view(id, row, areas, &overlays)))
            .collect();
        let pois = load_area_poi_catalog(chain)
            .inspect_err(|error| log::warn!("AreaPOI: {error:#}"))
            .ok();
        Ok(Self {
            continents,
            direct,
            pois,
        })
    }

    pub(super) fn continents(&self) -> Vec<WorldMapContinentView> {
        self.continents
            .iter()
            .map(|(_, view)| view.clone())
            .collect()
    }
    pub(super) fn direct_areas(&self) -> Vec<(u32, WorldMapZoneView)> {
        self.direct
            .iter()
            .map(|(id, _, view)| (*id, view.clone()))
            .collect()
    }
    pub(super) fn selection(&self, map: u32, top_zone: Option<u32>) -> Selection {
        if let Some((i, (_, continent))) = self
            .continents
            .iter()
            .enumerate()
            .find(|(_, (id, _))| *id == map)
        {
            let zone = top_zone
                .and_then(|area| continent.zones.iter().position(|zone| zone.area_id == area))
                .map_or(0, |zone| zone as u32 + 1);
            Selection {
                zone: Some((i as u32 + 1, zone)),
                direct: None,
            }
        } else {
            Selection {
                zone: None,
                direct: self
                    .direct
                    .iter()
                    .find(|(_, id, _)| *id == map)
                    .map(|(id, _, _)| *id),
            }
        }
    }

    pub(in crate::client) fn project(
        &self,
        selection: (u32, u32, Option<u32>),
        map: u32,
        x: f32,
        y: f32,
    ) -> Option<(f32, f32)> {
        match selection {
            (_, _, Some(area)) => self
                .direct
                .iter()
                .find(|(id, on, _)| *id == area && *on == map)
                .map(|(_, _, view)| zone_uv(view.loc_rect, x, y)),
            (0, _, None) => self
                .continents
                .iter()
                .find(|(on, _)| *on == map)
                .and_then(|(_, view)| view.sheet.as_ref())
                .map(|sheet| world_uv(sheet, x, y)),
            (continent, zone, None) => {
                let (_, view) = self
                    .continents
                    .get(continent as usize - 1)
                    .filter(|(on, _)| *on == map)?;
                let rect = if zone == 0 {
                    view.loc_rect
                } else {
                    view.zones.get(zone as usize - 1)?.loc_rect
                };
                Some(zone_uv(rect, x, y))
            }
        }
    }
}

fn world_uv(sheet: &WorldMapSheetRow, x: f32, y: f32) -> (f32, f32) {
    let u = (sheet.offset.0 * (1.0 / SPAN_U) + 0.5) - y * (1.0 / (SPAN_U * TILE)) * sheet.scale;
    let v = (sheet.offset.1 * (1.0 / SPAN_V) + 0.5) - x * (1.0 / (SPAN_V * TILE)) * sheet.scale;
    (u, v)
}
fn sheet_rect(sheet: &WorldMapSheetRow) -> Rect {
    let (left, right, top, bottom) = sheet.tiles;
    let x = (SPAN_U * 0.5 - sheet.scale * 32.) + sheet.offset.0;
    let y = (SPAN_V * 0.5 - sheet.scale * 32.) + sheet.offset.1;
    (
        (left as f32 * sheet.scale + x) * (1.0 / SPAN_U),
        (top as f32 * sheet.scale + y) * (1.0 / SPAN_V),
        ((right + 1) as f32 * sheet.scale + x) * (1.0 / SPAN_U),
        ((bottom + 1) as f32 * sheet.scale + y) * (1.0 / SPAN_V),
    )
}
fn zone_uv((left, right, top, bottom): Rect, x: f32, y: f32) -> (f32, f32) {
    let axis = |pos, low, high| {
        if pos == low || high == low {
            0.
        } else {
            1. - (pos - low) / (high - low)
        }
    };
    let (u, v) = (axis(y, right, left), axis(x, bottom, top));
    if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
        (u, v)
    } else {
        (0., 0.)
    }
}
