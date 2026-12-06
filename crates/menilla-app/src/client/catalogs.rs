//! Original startup DBCs used by glue records and live client identity reads.
use anyhow::{Context, Result};
use benilla_formats::{
    AreaTableCatalog, Chain, CharCreateCatalog, ChrClasses, CreatureCatalog, FactionCatalog,
};
use menilla_session::{realm::RealmTables, RosterNames};

pub struct ClientCatalogs {
    pub(super) world_map: super::world_map::Catalog,
    pub(super) world_state_ui: Option<benilla_formats::WorldStateUiCatalog>,
    pub area_triggers: Option<benilla_formats::AreaTriggerCatalog>,
    pub(super) quest_log: super::quest_log::Tables,
    pub page_materials: Option<benilla_formats::PageTextMaterialCatalog>,
    pub emote_sounds: Option<benilla_formats::EmoteSoundCatalog>,
    pub(super) emote_texts: Option<benilla_formats::EmoteTextCatalog>,
    pub blood: Option<benilla_formats::BloodCatalog>,
    pub bank_prices: Option<benilla_formats::BankBagSlotPrices>,
    pub(super) merchant: super::merchant::Tables,
    pub(super) mail: super::mail_host::Catalogs,
    pub(super) auction_houses: Option<benilla_formats::AuctionHouseCatalog>,
    pub(super) stable_prices: Option<benilla_formats::StableSlotPrices>,
    pub(super) ticket_tables: super::world_services::TicketTables,
    pub(super) pet_stats: Option<(
        benilla_formats::PetPersonalities,
        benilla_formats::PetLoyaltyNames,
    )>,
    pub(crate) taxi: Option<super::taxi::TaxiCatalogs>,
    pub(super) inventory: super::inventory::Tables,
    pub(crate) spells: Option<super::actions::Spells>,
    pub spell_visuals: Option<benilla_formats::SpellVisualCatalog>,
    pub spell_shakes: Option<menilla_world::runtime::source_camera_shake::ShakeData>,
    pub skill_lines: Option<benilla_formats::SkillLineCatalog>,
    pub(super) talents: Option<benilla_formats::TalentCatalog>,
    pub(super) skill_tiers: Option<benilla_formats::SkillTiers>,
    pub item_displays: Option<benilla_formats::ItemDisplayCatalog>,
    pub item_sub_classes: Option<benilla_formats::ItemSubClassCatalog>,
    pub spell_focus: Option<benilla_formats::SpellFocusCatalog>,
    pub spell_mechanics: Option<benilla_formats::SpellMechanicCatalog>,
    pub create: CharCreateCatalog,
    /// UnitRace preserves an existing row's blank columns, unlike glue's maps.
    pub races: Option<benilla_formats::ChrRaces>,
    pub(crate) exploration_sounds: Option<benilla_formats::ExplorationSoundCatalog>,
    pub classes: ChrClasses,
    pub factions: FactionCatalog,
    pub creatures: CreatureCatalog,
    pub areas: AreaTableCatalog,
    pub(super) lfg_dungeons: Vec<benilla_ui::script::LfgDungeon>,
    pub realms: RealmTables,
    pub region: u32,
    pub race_teams: std::collections::HashMap<u8, i8>,
    pub exhaustion: Option<Vec<(u8, String, f64)>>,
    pub chat_channels: benilla_formats::ChatChannelsCatalog,
    pub(super) server_messages: Option<benilla_formats::ServerMessagesCatalog>,
    pub(super) language_words: Option<benilla_formats::LanguageWords>,
    pub chat_languages: Option<benilla_formats::Languages>,
    pub default_languages: Option<benilla_formats::DefaultLanguages>,
    pub creature_types: Option<benilla_formats::CreatureTypeTable>,
    pub(super) armor_school: Option<u8>,
    pub(super) creature_spells: Option<benilla_formats::CreatureSpellData>,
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
        let areas = benilla_formats::load_area_table_catalog(chain).context("AreaTable.dbc")?;
        let inventory = super::inventory::Tables::load(chain);
        let world_map = super::world_map::Catalog::load(chain, &areas, inventory.maps.as_ref())
            .inspect_err(|error| log::warn!("world map: {error:#}"))
            .unwrap_or_default();
        Ok(Self {
            world_map,
            world_state_ui: benilla_formats::load_world_state_ui_catalog(chain)
                .inspect_err(|error| log::warn!("world-state UI: {error:#}"))
                .ok(),
            area_triggers: match benilla_formats::load_area_trigger_catalog(chain) {
                Ok(catalog) => Some(catalog),
                Err(error) => {
                    log::warn!("area_trigger: AreaTrigger.dbc failed to load: {error:#}");
                    None
                }
            },
            quest_log: super::quest_log::Tables::load(chain),
            lfg_dungeons: super::social_host::load_dungeons(chain),
            page_materials: benilla_formats::load_page_text_material_catalog(chain).ok(),
            emote_sounds: benilla_formats::load_emote_sound_catalog(chain).ok(),
            emote_texts: benilla_formats::load_emote_text_catalog(chain).ok(),
            blood: benilla_formats::load_blood_catalog(chain).ok(),
            bank_prices: benilla_formats::load_bank_bag_slot_prices(chain).ok(),
            merchant: super::merchant::Tables::load(chain),
            mail: super::mail_host::Catalogs::load(chain),
            auction_houses: benilla_formats::load_auction_houses(chain).ok(),
            stable_prices: benilla_formats::load_stable_slot_prices(chain).ok(),
            ticket_tables: super::world_services::TicketTables::load(chain),
            pet_stats: benilla_formats::load_pet_personalities(chain)
                .ok()
                .zip(benilla_formats::load_pet_loyalty_names(chain).ok()),
            taxi: match super::taxi::TaxiCatalogs::load(chain) {
                Ok(catalogs) => Some(catalogs),
                Err(error) => {
                    log::warn!("ui_taxi: the installed taxi catalogs could not load: {error:#}");
                    None
                }
            },
            inventory,
            item_displays: benilla_formats::load_item_display_catalog(chain).ok(),
            item_sub_classes: benilla_formats::load_item_sub_classes(chain).ok(),
            spell_focus: benilla_formats::load_spell_focus_catalog(chain).ok(),
            spell_mechanics: benilla_formats::load_spell_mechanic_catalog(chain).ok(),
            spell_shakes: menilla_world::runtime::source_camera_shake::ShakeData::load(chain).ok(),
            spell_visuals: match benilla_formats::load_spell_visual_catalog(chain) {
                Ok(catalog) => Some(catalog),
                Err(error) => {
                    log::warn!("spell visual tables unavailable; actual precast/kit resolution remains absent: {error:#}");
                    None
                }
            },
            spells: match super::actions::Spells::load(chain) {
                Ok(spells) => Some(spells),
                Err(error) => {
                    log::warn!("spell tables unavailable; the source absent-resource paths stand: {error:#}");
                    None
                }
            },
            talents: benilla_formats::load_talent_catalog(chain)
                .inspect_err(|error| log::warn!("talent catalog: {error:#}"))
                .ok(),
            skill_tiers: benilla_formats::load_skill_tiers(chain)
                .inspect_err(|error| log::warn!("skill tiers: {error:#}"))
                .ok(),
            skill_lines: match benilla_formats::load_skill_line_catalog(chain) {
                Ok(catalog) => Some(catalog),
                Err(error) => {
                    log::warn!(
                        "skill-line tables unavailable; source General fallback stands: {error:#}"
                    );
                    None
                }
            },
            races: match benilla_formats::load_chr_races(chain) {
                Ok(rows) => Some(rows),
                Err(error) => {
                    log::warn!(
                        "ChrRaces.dbc unavailable; live race identity stays absent: {error:#}"
                    );
                    None
                }
            },
            exploration_sounds: benilla_formats::load_exploration_sound_catalog(chain)
                .inspect_err(|error| log::warn!("exploration sound catalog: {error:#}"))
                .ok(),
            creature_types: match benilla_formats::load_creature_type_table(chain) {
                Ok(rows) => Some(rows),
                Err(error) => {
                    log::warn!(
                        "CreatureType.dbc unavailable; live creature type has no localized word: {error:#}"
                    );
                    None
                }
            },
            armor_school: benilla_formats::load_armor_school(chain)
                .inspect_err(|error| log::warn!("Resistances.dbc: {error:#}"))
                .ok()
                .flatten(),
            creature_spells: benilla_formats::load_creature_spell_data(chain)
                .inspect_err(|error| log::warn!("CreatureSpellData.dbc: {error:#}"))
                .ok(),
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
            server_messages: benilla_formats::load_server_messages_catalog(chain).ok(),
            language_words: benilla_formats::load_language_words(chain)
                .inspect_err(|error| log::warn!("chat language words: {error:#}"))
                .ok(),
            chat_channels: benilla_formats::load_chat_channels_catalog(chain)
                .context("ChatChannels.dbc")?,
            chat_languages: benilla_formats::load_languages(chain)
                .inspect_err(|e| log::warn!("chat language catalog: {e:#}"))
                .ok(),
            default_languages: benilla_formats::load_default_languages(chain)
                .inspect_err(|e| log::warn!("chat default languages: {e:#}"))
                .ok(),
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
            areas,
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
