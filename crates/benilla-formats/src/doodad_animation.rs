//! Cold data for pinned benilla-world::doodad_anim; no engine handles or clock.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{GlobalSeqBone, ModelAnimation, PlayableAnim, Skeleton};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DoodadTier {
    Static,
    GlobalSeqOnly,
    FirstSeq,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DoodadAnimation {
    pub version: u32,
    pub skeleton: Skeleton,
    pub globals: Vec<GlobalSeqBone>,
    /// Original sequence order, including every idle-family variation. Only one
    /// source track payload is transported; no sampled Myth clip duplicate.
    pub clips: Vec<ModelAnimation>,
    pub playable_lookup: Vec<PlayableAnim>,
}
impl DoodadAnimation {
    pub fn read(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(Self {
            version: 1,
            skeleton: crate::parse_m2_skeleton(bytes)?,
            globals: crate::parse_m2_global_sequence_bones(bytes),
            clips: crate::parse_m2_animations(bytes),
            playable_lookup: crate::parse_m2_playable_animation_lookup(bytes)?,
        })
    }
    pub fn idle_clip(&self) -> Option<&ModelAnimation> {
        self.clips
            .iter()
            .find(|c| c.anim_id == self.playable_lookup.first().map_or(0, |p| p.resolved_id))
            .or_else(|| self.clips.first())
    }
    pub fn tier(&self) -> DoodadTier {
        if self.skeleton.bones.is_empty() {
            DoodadTier::Static
        } else if self.idle_clip().is_some_and(|c| !c.is_rest_pose()) {
            DoodadTier::FirstSeq
        } else if !self.globals.is_empty() {
            DoodadTier::GlobalSeqOnly
        } else {
            DoodadTier::Static
        }
    }
    pub fn arms_for_sound(&self) -> bool {
        self.idle_clip().is_some_and(|idle| {
            self.clips
                .iter()
                .filter(|c| c.anim_id == idle.anim_id)
                .any(|c| c.events.iter().any(|e| sound_event(e.ident)))
        })
    }
    pub fn needs_host(&self) -> bool {
        self.tier() != DoodadTier::Static || self.arms_for_sound()
    }
    pub fn pick_variation(&self, id: u16, roll: u16) -> Option<&ModelAnimation> {
        let mut roll = i32::from(roll);
        let mut head = None;
        for clip in self.clips.iter().filter(|c| c.anim_id == id) {
            head.get_or_insert(clip);
            if roll < i32::from(clip.frequency) {
                return Some(clip);
            }
            roll -= i32::from(clip.frequency);
        }
        head
    }
}
pub fn sound_event(ident: [u8; 4]) -> bool {
    [*b"$DSL", *b"$DSO", *b"$DSE", *b"$SND"].contains(&ident)
}
