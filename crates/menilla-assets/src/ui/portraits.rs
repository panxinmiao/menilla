//! Unit-frame portrait slots from pinned benilla 63167449 portrait::SLOTS.
//! Each token has its own texture; the UI never substitutes the player's face.
pub const SLOTS: [&str; 14] = [
    "player",
    "target",
    "targettarget",
    "pet",
    "npc",
    "party1",
    "party2",
    "party3",
    "party4",
    "partypet1",
    "partypet2",
    "partypet3",
    "partypet4",
    benilla_ui::script::LOOT_PORTRAIT_UNIT,
];
const TEXTURE_BASE: usize = usize::MAX - 1024;
pub fn slot(token: &str) -> Option<usize> {
    SLOTS.iter().position(|&t| t == token)
}
pub fn texture(slot: usize) -> usize {
    assert!(slot < SLOTS.len());
    TEXTURE_BASE + slot
}
pub fn texture_slot(texture: usize) -> Option<usize> {
    (TEXTURE_BASE..TEXTURE_BASE + SLOTS.len())
        .contains(&texture)
        .then(|| texture - TEXTURE_BASE)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_source_slot_has_an_independent_reserved_texture() {
        for (index, token) in SLOTS.iter().enumerate() {
            assert_eq!(slot(token), Some(index));
            assert_eq!(texture_slot(texture(index)), Some(index));
            assert_eq!(
                super::super::source_models::texture_slot(texture(index)),
                None
            );
        }
        assert_eq!(slot("mouseover"), None);
        assert_eq!(slot("party5"), None);
        assert_eq!(texture_slot(super::super::PLAYER_PORTRAIT_TEXTURE), None);
    }
}
