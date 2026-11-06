//! Pinned 63167449 creature_type.rs: form > template > shipped race type.
//! Pure descriptor/catalog reads; the complete spell gameplay resource is not
//! needed just to borrow SpellShapeshiftForm's original creature-type column.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::NameCache;
use benilla_formats::{CreatureTypeTable, ShapeshiftForm};
use benilla_protocol::ObjectFields;
use std::collections::HashMap;

/// Source absent-resource branches are retained. Production supplies the actual
/// loaded catalogs; None means that source is missing, not a fabricated table.
#[derive(Clone, Copy, Default)]
pub(crate) struct CreatureTypeSources<'a> {
    pub(crate) names: Option<&'a NameCache>,
    pub(crate) forms: Option<&'a HashMap<u32, ShapeshiftForm>>,
    pub(crate) words: Option<&'a CreatureTypeTable>,
}
impl<'a> CreatureTypeSources<'a> {
    pub(crate) fn word(&self, creature_type: u32) -> Option<&'a str> {
        self.words?.name(creature_type)
    }
    pub(crate) fn of(&self, fields: &ObjectFields) -> u32 {
        let form = self
            .forms
            .and_then(|forms| forms.get(&u32::from(fields.unit_shapeshift_form())))
            .map(|row| row.creature_type)
            .filter(|&ty| ty > 0);
        if let Some(ty) = form {
            return ty as u32;
        }
        let record = self
            .names
            .zip(fields.object_entry())
            .and_then(|(names, entry)| names.creature_type(entry));
        if let Some(ty) = record {
            // Zero is a real template answer and does not fall through to race.
            return ty;
        }
        race_creature_type((fields.unit_bytes_0().unwrap_or(0) & 0xff) as u8)
    }
}

/// The owning source encodes the nine shipped ChrRaces column-9 rows here.
/// Preserve that actual implementation rather than invent an unknown-race row.
fn race_creature_type(race: u8) -> u32 {
    if (1..=9).contains(&race) {
        7
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::names::tests::creature;

    fn fields(entry: u32, race: u32, form: u32) -> ObjectFields {
        ObjectFields::from_pairs(&[(3, entry), (36, race), (138, form << 16)])
    }
    #[test]
    fn actual_form_template_race_order_keeps_zero_and_absent_sources_distinct() {
        let mut names = NameCache::default();
        let mut event = creature(69, Some("Unit"));
        if let benilla_protocol::SessionEvent::CreatureName { creature_type, .. } = &mut event {
            *creature_type = Some(0);
        }
        super::super::file_creature(event, &mut names);
        let forms = HashMap::from([
            (
                1,
                ShapeshiftForm {
                    creature_type: 1,
                    ..Default::default()
                },
            ),
            (
                2,
                ShapeshiftForm {
                    creature_type: -1,
                    ..Default::default()
                },
            ),
            (
                17,
                ShapeshiftForm {
                    creature_type: 0,
                    ..Default::default()
                },
            ),
        ]);
        let words = CreatureTypeTable::from_rows([(1, "Beast", 0), (7, "Humanoid", 0)]);
        let sources = CreatureTypeSources {
            names: Some(&names),
            forms: Some(&forms),
            words: Some(&words),
        };
        assert_eq!(
            sources.of(&fields(69, 1, 1)),
            1,
            "positive form precedes zero template"
        );
        assert_eq!(
            sources.of(&fields(69, 1, 2)),
            0,
            "negative form falls through, but zero template is authoritative"
        );
        assert_eq!(sources.of(&fields(0, 5, 17)), 7);
        assert_eq!(sources.of(&fields(0, 9, 99)), 7);
        assert_eq!(sources.of(&fields(0, 10, 0)), 0);
        assert_eq!(sources.word(sources.of(&fields(0, 1, 1))), Some("Beast"));
        assert_eq!(CreatureTypeSources::default().of(&fields(0, 1, 1)), 7);
        assert_eq!(
            CreatureTypeSources::default().word(7),
            None,
            "absent words are not guessed English"
        );
    }
}
