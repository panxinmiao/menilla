//! North-up outdoor grid and authored WMO interior minimaps from pinned benilla.
//! WoW +X is north/up; +Y is west/left. Myth local +X/+Z is east/south.
use myth::math::Vec2;
mod interior;
pub(super) use interior::Interior;
pub(super) fn outdoor_key(map: &str, x: u32, y: u32) -> String {
    format!("{}\\map{x}_{y}.blp", map.to_ascii_lowercase())
}
pub const TILE_YARDS: f32 = 1600. / 3.;
pub fn wow_position(origin: [f32; 2], local: Vec2) -> [f32; 2] {
    [origin[0] - local.y, origin[1] - local.x]
}
pub fn grid(world: [f32; 2]) -> [f32; 2] {
    [32. - world[1] / TILE_YARDS, 32. - world[0] / TILE_YARDS]
}
pub fn tiles(world: [f32; 2], radius: f32) -> Vec<(u32, u32)> {
    let nw = grid([world[0] + radius, world[1] + radius]);
    let se = grid([world[0] - radius, world[1] - radius]);
    let cell = |v: f32| v.floor().clamp(0., 63.) as u32;
    let mut out = Vec::new();
    for y in cell(nw[1])..=cell(se[1]) {
        for x in cell(nw[0])..=cell(se[0]) {
            out.push((x, y));
        }
    }
    out
}
