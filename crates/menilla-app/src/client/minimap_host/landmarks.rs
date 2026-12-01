//! The three ranked landmark models and the in-range POI atlas icons.
use benilla_formats::AreaPoi;
use benilla_ui::script::{MinimapRimArrow, QuestBlip, UnitMapPosition};

use super::Guide;

const RANK_RADIUS: f32 = 694.444;

/// Static slot numbers used by the shared Minimap model to choose the animation.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum Source {
    AreaPoi = -2,
    Quest = 0,
    Guide = 1,
    Corpse = 2,
}

#[derive(Clone, Copy)]
pub(super) struct Landmark<'a> {
    name: &'a str,
    pos: [f32; 2],
    rank: i32,
    flags: u32,
    icon: u32,
    source: Source,
}

impl<'a> Landmark<'a> {
    pub(super) fn dbc(poi: &'a AreaPoi) -> Self {
        Self {
            name: &poi.name,
            pos: [poi.pos[0], poi.pos[1]],
            rank: poi.importance as i32,
            flags: poi.flags,
            icon: poi.icon,
            source: Source::AreaPoi,
        }
    }

    pub(super) fn quest(quest: &'a QuestBlip) -> Self {
        Self {
            name: &quest.name,
            pos: [quest.x, quest.y],
            rank: quest.rank as i32,
            flags: 0,
            icon: 5,
            source: Source::Quest,
        }
    }

    pub(super) fn guard(guide: &'a Guide) -> Self {
        Self {
            name: &guide.marker.name,
            pos: [guide.marker.pos.0, guide.marker.pos.1],
            rank: guide.rank as i32,
            flags: guide.flags,
            icon: guide.icon,
            source: Source::Guide,
        }
    }

    pub(super) fn corpse(point: UnitMapPosition, name: &'a str) -> Self {
        Self {
            name,
            pos: [point.x, point.y],
            rank: -1,
            flags: 2,
            icon: 7,
            source: Source::Corpse,
        }
    }
}

pub(super) type ArrowKey = (String, [u32; 2]);

pub(super) struct Selection<'a> {
    pub(super) icons: Vec<([f32; 2], u32)>,
    rim: Vec<(f32, Landmark<'a>)>,
}

pub(super) fn select<'a>(
    candidates: impl Iterator<Item = Landmark<'a>>,
    position: [f32; 3],
    radius: f32,
) -> Selection<'a> {
    let mut icons = Vec::new();
    let mut rim = Vec::new();
    for poi in candidates {
        let distance = (poi.pos[0] - position[0]).hypot(poi.pos[1] - position[1]);
        // The paint pass applies the icon's distance test against that widget's
        // half-pixel-snapped origin. The model pass below uses the exact player position.
        if poi.flags & 2 != 0 && poi.icon < 64 {
            icons.push((poi.pos, poi.icon));
        }
        if distance / radius > 0.8 && (distance <= RANK_RADIUS || poi.source == Source::Corpse) {
            rim.push((distance, poi));
        }
    }
    rim.sort_by(|(da, a), (db, b)| a.rank.cmp(&b.rank).then(da.total_cmp(db)));
    rim.truncate(3);
    Selection { icons, rim }
}

impl Selection<'_> {
    pub(super) fn records(&self, pos: [f32; 3]) -> Vec<MinimapRimArrow> {
        self.rim
            .iter()
            .map(|(_, poi)| MinimapRimArrow {
                bearing: (poi.pos[1] - pos[1]).atan2(poi.pos[0] - pos[0]),
                slot: poi.source as i32,
                indoors: matches!(poi.source, Source::Guide | Source::Corpse),
            })
            .collect()
    }

    pub(super) fn update_keys(&self, keys: &mut Vec<ArrowKey>) -> bool {
        if self.rim.len() == keys.len()
            && self
                .rim
                .iter()
                .zip(keys.iter())
                .all(|((_, poi), (name, pos))| {
                    poi.name == name && poi.pos.map(f32::to_bits) == *pos
                })
        {
            return false;
        }
        keys.clear();
        keys.extend(
            self.rim
                .iter()
                .map(|(_, poi)| (poi.name.to_owned(), poi.pos.map(f32::to_bits))),
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_then_distance_keeps_three_and_only_the_corpse_has_unlimited_range() {
        let row = |name, distance, rank, source| Landmark {
            name,
            pos: [0., distance],
            rank,
            flags: 0,
            icon: 6,
            source,
        };
        let candidates = [
            Landmark {
                flags: 2,
                ..row("near", 80., 0, Source::AreaPoi)
            },
            Landmark {
                flags: 2,
                icon: 64,
                ..row("out of atlas", 40., 0, Source::AreaPoi)
            },
            row("at limit", RANK_RADIUS, 2, Source::AreaPoi),
            row("beyond limit", 695., -5, Source::Guide),
            row("quest", 100., 2, Source::Quest),
            row("guide", 300., 1, Source::Guide),
            row("corpse", 1200., -1, Source::Corpse),
        ];
        let selected = select(candidates.into_iter(), [0.; 3], 100.);
        assert_eq!(selected.icons, [([0., 80.], 6)]);
        let records = selected.records([0.; 3]);
        assert_eq!(
            records
                .iter()
                .map(|r| (r.slot, r.indoors))
                .collect::<Vec<_>>(),
            [(2, true), (1, true), (0, false)]
        );
        assert!(
            records
                .iter()
                .all(|r| r.bearing == std::f32::consts::FRAC_PI_2)
        );
        let mut keys = Vec::new();
        assert!(selected.update_keys(&mut keys));
        assert!(!selected.update_keys(&mut keys));
        let only_at_limit = select([candidates[2]].into_iter(), [0.; 3], 100.);
        assert!(only_at_limit.update_keys(&mut keys));
        assert_eq!(keys[0].0, "at limit");
    }
}
