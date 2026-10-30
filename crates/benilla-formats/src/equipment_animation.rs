//! Cold equipment animation contract, carried with the equipped M2, never its wearer.
//! Selection/clock rules are the pinned equipment/spawn.rs and ranged_flex.rs.
use crate::{GlobalSeqBone, ModelAnimation, PlayableAnim, Skeleton};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct EquipmentAnimation {
    pub version: u32,
    pub skeleton: Skeleton,
    pub globals: Vec<GlobalSeqBone>,
    pub clips: Vec<ModelAnimation>,
    pub animation_lookup: Vec<u16>,
    pub playable_lookup: Vec<PlayableAnim>,
    /// Source held slot 2, not an inference from the M2 filename.
    pub ranged_slot: bool,
    pub flexes: bool,
    /// Non-billboard emitter anchors need an idle pose even for a bind-pose mesh.
    pub poses_emitters: bool,
}
impl EquipmentAnimation {
    pub fn owns(&self, id: u16) -> bool {
        self.animation_lookup
            .get(id as usize)
            .is_some_and(|&s| s != 0xffff)
    }
    pub fn find(&self, id: u16) -> Option<&ModelAnimation> {
        self.clips.iter().find(|c| c.anim_id == id)
    }
    pub fn idle_clip(&self) -> Option<&ModelAnimation> {
        self.find(self.playable_lookup.first().map_or(0, |p| p.resolved_id))
            .or_else(|| self.clips.first())
    }
    pub fn resolved(&self, id: u16) -> u16 {
        self.playable_lookup
            .get(id as usize)
            .map_or(id, |p| p.resolved_id)
    }
}
