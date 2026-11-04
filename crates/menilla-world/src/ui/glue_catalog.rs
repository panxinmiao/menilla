//! Engine-independent seating of the original character-create DBC surface.
//! Port of benilla-app/ui_script/glue_create.rs::create_catalog at pinned
//! 03b99f4, with CreatureCatalog in place of its Bevy resource wrapper.
//! See glue.PROVENANCE.json. No account or game-specific race/class policy.
use benilla_formats::{
    CharCreateCatalog, ChrClasses, CreatureCatalog, FactionCatalog, FactionTemplate,
};
use benilla_ui::script::{
    GlueCreateCatalog, GlueCreateClass, GlueCreateCounts, GlueCreateRace, GlueNameRow,
};

fn groups<'a>(
    factions: &'a FactionCatalog,
    template: &FactionTemplate,
) -> impl Iterator<Item = &'a benilla_formats::FactionGroupRow> {
    let mask = template.group_mask;
    factions
        .faction_groups()
        .iter()
        .filter(move |group| group.mask_id != 0 && mask & 1u32.wrapping_shl(group.mask_id) != 0)
}

pub fn build(
    create: &CharCreateCatalog,
    classes: &ChrClasses,
    factions: &FactionCatalog,
    creatures: &CreatureCatalog,
) -> GlueCreateCatalog {
    let mut catalog = GlueCreateCatalog::default();
    for side in ["Alliance", "Horde"] {
        for row in create.race_rows() {
            if row.flags & 1 != 0 {
                continue;
            }
            let Some(template) = factions.template(row.faction) else {
                continue;
            };
            for _ in groups(factions, template).filter(|g| g.internal.eq_ignore_ascii_case(side)) {
                let id = row.id;
                let token = |s: Option<&str>| s.unwrap_or_default().to_owned();
                catalog.races.push(GlueCreateRace {
                    id,
                    name: token(create.race_name(id)),
                    file: token(create.race_file(id)),
                    faction: groups(factions, template)
                        .next()
                        .map(|g| (g.name.clone(), g.internal.clone())),
                    tokens: [
                        token(create.facial_hair_customization(id, 0)),
                        token(create.facial_hair_customization(id, 1)),
                        token(create.hair_customization(id)),
                    ],
                });
            }
        }
    }
    for race in catalog.races.iter().map(|r| r.id) {
        let list = create.class_list(race);
        for &class in &list {
            if classes.has_row(u32::from(class)) {
                catalog.classes.insert(
                    class,
                    GlueCreateClass {
                        name: classes.name(u32::from(class)).unwrap_or_default().into(),
                        file: classes.file(u32::from(class)).unwrap_or_default().into(),
                    },
                );
            }
        }
        catalog.class_lists.insert(race, list);
        for sex in 0..=2 {
            if let Some(range) = create.ranges(race, sex) {
                catalog.counts.insert(
                    (race, sex),
                    GlueCreateCounts {
                        skin: i32::from(range.skin),
                        face: i32::from(range.face),
                        hair_styles: i32::from(range.hair_style),
                        hair_colors: (0..range.hair_style)
                            .map(|style| i32::from(create.hair_colors(race, sex, style)))
                            .collect(),
                        facial_hair: i32::from(range.facial_hair),
                    },
                );
            }
            if create.body_display(race, sex).is_some_and(|display| {
                creatures
                    .model(display)
                    .is_some_and(|model| !model.model_path.is_empty())
            }) {
                catalog.models.insert((race, sex));
            }
        }
    }
    catalog.names = create
        .name_gen()
        .iter()
        .map(|row| GlueNameRow {
            race: row.race,
            sex: row.sex,
            name: row.name.clone(),
        })
        .collect();
    catalog
}
