//! Original startup DBCs used by glue records and live client identity reads.
use anyhow::{Context, Result};
use benilla_formats::{
    AreaTableCatalog, Chain, CharCreateCatalog, ChrClasses, CreatureCatalog, FactionCatalog,
};
use menilla_session::{realm::RealmTables, RosterNames};

pub struct ClientCatalogs {
    pub create: CharCreateCatalog,
    /// UnitRace preserves an existing row's blank columns, unlike glue's maps.
    pub races: Option<benilla_formats::ChrRaces>,
    pub classes: ChrClasses,
    pub factions: FactionCatalog,
    pub creatures: CreatureCatalog,
    pub areas: AreaTableCatalog,
    pub realms: RealmTables,
    pub region: u32,
    pub race_teams: std::collections::HashMap<u8, i8>,
    pub exhaustion: Option<Vec<(u8, String, f64)>>,
    pub chat_channels: benilla_formats::ChatChannelsCatalog,
    /// The source name/type readers borrow these tables without a spell owner.
    pub shapeshift_forms: Option<std::collections::HashMap<u32, benilla_formats::ShapeshiftForm>>,
    pub creature_types: Option<benilla_formats::CreatureTypeTable>,
    /// The source installs the family resource only when both original tables load.
    pub pet_families: Option<(
        benilla_formats::CreatureFamilies,
        benilla_formats::PetFoodNames,
    )>,
}

impl ClientCatalogs {
    pub fn load(chain: &mut Chain) -> Result<Self> {
        let region = benilla_formats::client_region(chain);
        let categories = match benilla_formats::load_realm_categories(chain, region) {
            Ok(rows) => Some(rows),
            Err(error) => {
                log::warn!(
                    "realm list: Cfg_Categories.dbc failed to load; the source untabbed list stands: {error:#}"
                );
                None
            }
        };
        let types = match benilla_formats::load_realm_configs(chain) {
            Ok(rows) => rows,
            Err(error) => {
                log::warn!(
                    "realm list: Cfg_Configs.dbc failed to load; the source Normal type remains: {error:#}"
                );
                Default::default()
            }
        };
        Ok(Self {
            races: match benilla_formats::load_chr_races(chain) {
                Ok(rows) => Some(rows),
                Err(error) => {
                    log::warn!(
                        "ChrRaces.dbc unavailable; live race identity stays absent: {error:#}"
                    );
                    None
                }
            },
            shapeshift_forms: match benilla_formats::load_shapeshift_forms(chain) {
                Ok(rows) => Some(rows),
                Err(error) => {
                    log::warn!(
                        "SpellShapeshiftForm.dbc unavailable; live creature type has no form override: {error:#}"
                    );
                    None
                }
            },
            creature_types: match benilla_formats::load_creature_type_table(chain) {
                Ok(rows) => Some(rows),
                Err(error) => {
                    log::warn!(
                        "CreatureType.dbc unavailable; live creature type has no localized word: {error:#}"
                    );
                    None
                }
            },
            pet_families: match (
                benilla_formats::load_creature_families(chain),
                benilla_formats::load_pet_food_names(chain),
            ) {
                (Ok(families), Ok(foods)) => Some((families, foods)),
                (families, foods) => {
                    let error = families.err().or(foods.err()).expect("one table failed");
                    log::warn!(
                        "pet family tables unavailable; the family word and diet stay absent: {error:#}"
                    );
                    None
                }
            },
            chat_channels: benilla_formats::load_chat_channels_catalog(chain)
                .context("ChatChannels.dbc")?,
            exhaustion: match benilla_formats::load_exhaustion(chain) {
                Ok(rows) => Some(
                    rows.into_iter()
                        .map(|r| (r.id as u8, r.name, f64::from(r.factor)))
                        .collect(),
                ),
                Err(error) => {
                    log::error!(
                        "ui_unit: Exhaustion.dbc failed — shipped-table fallback holds: {error:#}"
                    );
                    None
                }
            },
            race_teams: benilla_formats::load_race_pvp_teams(chain).unwrap_or_else(|error| {
                log::warn!("race PvP teams failed to load; no race has a faction group: {error:#}");
                Default::default()
            }),
            create: CharCreateCatalog::load(chain).context("character creation DBCs")?,
            classes: benilla_formats::load_chr_classes(chain).context("ChrClasses.dbc")?,
            factions: benilla_formats::load_faction_catalog(chain).context("faction DBCs")?,
            creatures: benilla_formats::load_creature_catalog(chain)
                .context("creature model DBCs")?,
            areas: benilla_formats::load_area_table_catalog(chain).context("AreaTable.dbc")?,
            realms: RealmTables { categories, types },
            region,
        })
    }

    pub fn roster_names(&self) -> RosterNames<'_> {
        RosterNames {
            areas: Some(&self.areas),
            create: Some(&self.create),
            classes: Some(&self.classes),
            creatures: Some(&self.creatures),
        }
    }

    pub fn creation(&self) -> benilla_ui::script::GlueCreateCatalog {
        menilla_world::ui::glue_catalog::build(
            &self.create,
            &self.classes,
            &self.factions,
            &self.creatures,
        )
    }
}
