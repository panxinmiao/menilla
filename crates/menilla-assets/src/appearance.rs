//! Source appearance assembly receives explicit host-selected equipment facts.
use anyhow::{ensure, Context, Result};
use benilla_formats::{BlpMipChain, CharCreateCatalog};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
pub mod equipment;
pub mod item_glow;
pub mod npc;
pub mod palettes;
pub mod virtual_items;
pub use equipment::{dress_loadout, EquipmentPolicy};
pub use palettes::preserve_equipment_palettes;
pub struct Dressed {
    pub textures: HashMap<String, BlpMipChain>,
    pub provenance: Value,
}
/// Raw DBC indices, never a UI choice's one-based label. Class remains a separate
/// input because this crate dresses source art; it does not decide playable races.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CharacterAppearanceRequest {
    pub race_id: u8,
    /// WoW sex byte: 0 male, 1 female.
    pub sex: u8,
    pub skin: u8,
    pub face: u8,
    pub hair_style: u8,
    pub hair_color: u8,
    pub facial_hair: u8,
    /// Head, shoulder, chest, waist, legs, feet, wrist, hands, mainhand, offhand.
    pub display_ids: [u32; 10],
    pub weapon_sheathed: bool,
    pub show_helmet: bool,
}

impl CharacterAppearanceRequest {
    /// Reject invalid indices instead of silently producing another appearance.
    /// No hardcoded customization limits or race/class gate: the host owns
    /// class availability independently of decoding a source appearance.
    pub fn validate(&self, catalog: &CharCreateCatalog) -> Result<()> {
        ensure!(
            (1..=8).contains(&self.race_id),
            "Unsupported character race {}",
            self.race_id
        );
        ensure!(self.sex <= 1, "Unsupported character sex {}", self.sex);
        let ranges = catalog
            .ranges(self.race_id, self.sex)
            .context("Character customization ranges missing from source DBCs")?;
        for (name, value, count) in [
            ("skin", self.skin, ranges.skin),
            ("face", self.face, ranges.face),
            ("hair_style", self.hair_style, ranges.hair_style),
            (
                "hair_color",
                self.hair_color,
                catalog.hair_colors(self.race_id, self.sex, self.hair_style),
            ),
            ("facial_hair", self.facial_hair, ranges.facial_hair),
        ] {
            ensure!(
                value < count,
                "race {} sex {} {name} index {value} outside source range 0..{count}",
                self.race_id,
                self.sex
            );
        }
        ensure!(
            catalog.body_display(self.race_id, self.sex).is_some(),
            "Character body display missing from ChrRaces"
        );
        Ok(())
    }
}

pub mod client;
