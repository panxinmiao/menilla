//! Pinned631 sound/creature.rs unit voice slot, separate from combat bus budgets.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
#[derive(Clone, Copy, Debug, Default)]
pub struct BarkSounds {
    pub aggro: u32,
    pub pet_order: u32,
    pub pet_attack: u32,
    pub death: u32,
}
impl BarkSounds {
    pub fn from_voice(v: &benilla_formats::CreatureVoice) -> Self {
        Self {
            aggro: v.aggro,
            pet_order: v.pet_order,
            pet_attack: v.pet_attack,
            death: v.death,
        }
    }
    pub fn kit(self, state: u8) -> u32 {
        match state {
            0 => self.aggro,
            1 => self.pet_order,
            2 => self.pet_attack,
            4 => self.death,
            _ => 0,
        }
    }
}
pub const AGGRO: u8 = 0;
pub const DEATH: u8 = 4;
pub struct BarkTransition<V> {
    pub stop: Option<V>,
    pub kit: u32,
    pub state: u8,
}
pub struct BarkSlot<V> {
    voice: Option<(V, u8)>,
}
impl<V> Default for BarkSlot<V> {
    fn default() -> Self {
        Self { voice: None }
    }
}
impl<V: Copy> BarkSlot<V> {
    pub fn live(&self, playing: impl FnOnce(V) -> bool) -> bool {
        self.voice.is_some_and(|(voice, _)| playing(voice))
    }
    /// No row and an active object sound return before the priority test. An
    /// accepted higher state stops the old voice even if its own column is zero.
    pub fn request(
        &mut self,
        voice: Option<BarkSounds>,
        state: u8,
        object_sound: bool,
        playing: impl FnOnce(V) -> bool,
    ) -> Option<BarkTransition<V>> {
        let voice = voice?;
        if object_sound {
            return None;
        }
        let held = self.voice.filter(|(id, _)| playing(*id));
        if held.is_some_and(|(_, old)| state <= old) {
            return None;
        }
        self.voice = None;
        Some(BarkTransition {
            stop: held.map(|(id, _)| id),
            kit: voice.kit(state),
            state,
        })
    }
    pub fn latch(&mut self, voice: V, state: u8) {
        self.voice = Some((voice, state));
    }
}
#[derive(Default)]
pub struct DeathEdge {
    alive: Option<bool>,
}
impl DeathEdge {
    /// A first-seen dead unit has no health edge and makes no death cry.
    pub fn observe(&mut self, alive: bool) -> bool {
        let died = self.alive == Some(true) && !alive;
        self.alive = Some(alive);
        died
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bark_row_object_priority_and_zero_column_keep_source_order() {
        let mut slot = BarkSlot::default();
        let voice = BarkSounds {
            aggro: 10,
            death: 0,
            ..Default::default()
        };
        assert_eq!(
            slot.request(Some(voice), AGGRO, false, |_| false)
                .unwrap()
                .kit,
            10
        );
        slot.latch(7, AGGRO);
        assert!(slot.request(None, DEATH, false, |_| true).is_none());
        assert!(slot.request(Some(voice), DEATH, true, |_| true).is_none());
        assert!(slot.request(Some(voice), AGGRO, false, |_| true).is_none());
        let next = slot.request(Some(voice), DEATH, false, |_| true).unwrap();
        assert_eq!(next.stop, Some(7));
        assert_eq!(next.kit, 0);
        assert!(
            slot.request(Some(voice), AGGRO, false, |_| true).is_some(),
            "zero column leaves no sounding slot"
        );
        let mut health = DeathEdge::default();
        assert!(!health.observe(false));
        assert!(!health.observe(true));
        assert!(health.observe(false));
        assert!(!health.observe(false));
    }
}
