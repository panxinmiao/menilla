//! Exact physical WMO floor claims and original per-room audio overrides.
//! Audio field precedence follows pinned benilla sound/interior.rs + sound/zone.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use anyhow::Result;
use benilla_formats::{AreaSoundCatalog, WmoArea, WmoAreaCatalog};
use menilla_assets::source_wmo_portal::WmoInteriorKeys;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteriorAudio {
    pub row_id: u32,
    pub sound_provider: [u32; 2],
    pub ambience: u32,
    pub zone_music: u32,
    pub intro_sound: u32,
}
impl From<&WmoArea> for InteriorAudio {
    fn from(row: &WmoArea) -> Self {
        Self {
            row_id: row.id,
            sound_provider: row.sound_provider,
            ambience: row.ambience,
            zone_music: row.zone_music,
            intro_sound: row.intro_sound,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct AudioLocation {
    pub area: Option<u32>,
    pub interior: Option<InteriorAudio>,
}

pub struct ResolvedAudio {
    pub music: u32,
    pub intro: Option<(u32, u32, u32)>,
    pub ambience: u32,
}

/// Nonzero WMO keys override the AreaTable parent walk independently. Zero
/// falls through, matching the pinned adapter (not a claim about untraced client code).
pub fn resolve(catalog: &AreaSoundCatalog, location: AudioLocation, phase: usize) -> ResolvedAudio {
    let base = location.area.and_then(|id| catalog.resolve(id));
    let interior = location.interior.unwrap_or_default();
    let music = if interior.zone_music != 0 {
        interior.zone_music
    } else {
        base.as_ref().and_then(|r| r.music).map_or(0, |r| r.id)
    };
    let intro = if interior.intro_sound != 0 {
        catalog.intro(interior.intro_sound)
    } else {
        base.as_ref().and_then(|r| r.intro)
    }
    .map(|r| (r.id, r.sound_id, r.min_delay_minutes));
    let ambience = (interior.ambience != 0)
        .then(|| catalog.ambience_row(interior.ambience))
        .flatten()
        .map(|r| r.kits[phase])
        .filter(|id| *id != 0)
        .or_else(|| {
            base.as_ref()
                .and_then(|r| r.ambience)
                .map(|r| r.kits[phase])
        })
        .unwrap_or(0);
    ResolvedAudio {
        music,
        intro,
        ambience,
    }
}

/// Only the source DBC join remains here; geometry authority is the shared
/// PreparedEnvironment query, never a second set of manifest triangles.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Rooms {
    catalog: WmoAreaCatalog,
}
impl Rooms {
    pub fn new(_manifest: &Value, catalog: WmoAreaCatalog) -> Result<Self> {
        Ok(Self { catalog })
    }
    pub fn row(&self, keys: Option<WmoInteriorKeys>) -> Option<WmoArea> {
        let keys = keys?;
        self.catalog
            .resolve(keys.wmo_id, keys.name_set, keys.group_area_id)
    }
    pub fn evidence(&self) -> Value {
        json!({"claim":"shared source track_current_interior: character +1.7, scored render/portal ray",
            "parallel_collision_query":false,
            "source":"WMOAreaTable exact group / whole WMO / name set 0; nonzero audio fields override AreaTable"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: u32, music: u32) -> WmoArea {
        WmoArea {
            id,
            sound_provider: [0; 2],
            ambience: 0,
            zone_music: music,
            intro_sound: 0,
            area_table_id: id,
            name: String::new(),
        }
    }
    #[test]
    fn original_group_default_and_nameset_fallback_override_music_without_area_table_music() {
        let mut group = row(4, 0);
        group.ambience = 9;
        let catalog =
            WmoAreaCatalog::from_rows([(4489, 0, u32::MAX, row(3456, 301)), (4489, 0, 2, group)]);
        let rooms = Rooms::new(&json!({}), catalog).unwrap();
        let claimed = rooms
            .row(Some(WmoInteriorKeys {
                wmo_id: 4489,
                name_set: 1,
                group_area_id: 2,
            }))
            .unwrap();
        assert_eq!(
            (claimed.id, claimed.zone_music, claimed.ambience),
            (4, 301, 9)
        );
        let areas = AreaSoundCatalog::zone_music_for_tests(301, [1; 2], [2; 2]);
        let resolved = resolve(
            &areas,
            AudioLocation {
                area: Some(3456),
                interior: Some((&claimed).into()),
            },
            0,
        );
        assert_eq!(
            resolved.music, 301,
            "Naxx AreaTable has no music; WMO must supply it"
        );
        assert_eq!(resolve(&areas, AudioLocation::default(), 0).music, 0);
    }
}
