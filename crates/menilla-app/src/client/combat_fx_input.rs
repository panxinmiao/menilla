//! Source melee-impact facts, captured allocation identity and live blood CVar.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{combat_presentation::PresentationDebt, cvars::CvarChanged, NativeSession};
use benilla_protocol::messages::AttackerState;
use menilla_world::effects::client::Owner;

#[derive(Clone, Debug)]
pub(crate) struct MeleeReceipt {
    pub swing: AttackerState,
    pub text_only: bool,
    pub natural: Option<u8>,
    pub attacker_allocation: Option<u64>,
    pub victim_allocation: Option<u64>,
}
impl MeleeReceipt {
    pub(crate) fn capture(debt: &PresentationDebt) -> Option<Self> {
        let PresentationDebt::MeleeImpact {
            swing,
            text_only,
            natural,
            attacker_allocation,
            victim_allocation,
        } = debt
        else {
            return None;
        };
        Some(Self {
            swing: swing.clone(),
            text_only: *text_only,
            natural: *natural,
            attacker_allocation: *attacker_allocation,
            victim_allocation: *victim_allocation,
        })
    }
    pub(crate) fn bleeds(&self) -> bool {
        !self.text_only
            && self.swing.hit_info & 2 != 0
            && self.swing.damage > 0
            && matches!(self.swing.victim_state, 1 | 4)
    }
}
pub(crate) struct BloodInput {
    pub victim: Owner,
    pub attacker: Option<Owner>,
    pub display: u32,
}
fn violence(value: i32, locale: usize) -> usize {
    let cap = [2, 1, 2, 2, 2, 2, 2, 2][locale.min(7)];
    if (0..=cap).contains(&value) {
        value as usize
    } else {
        cap as usize
    }
}
/// The source independent callback word, not the CVar's retained text/overlay.
pub(crate) struct ViolenceLevel(pub(crate) usize);
impl Default for ViolenceLevel {
    fn default() -> Self {
        Self(2)
    }
}
impl ViolenceLevel {
    pub(crate) fn changed(&mut self, change: &CvarChanged, locale: usize) -> bool {
        if !change.is("violenceLevel") {
            return false;
        }
        self.0 = violence(benilla_ui::script::s_str_to_int(&change.new), locale);
        true
    }
}
impl NativeSession {
    pub(crate) fn melee_violence_locale(&self) -> usize {
        self.chain.locale().index()
    }
    pub(crate) fn melee_blood_input(&self, receipt: &MeleeReceipt) -> Option<BloodInput> {
        if !receipt.bleeds() {
            return None;
        }
        let s = self.shared.borrow();
        let victim = s
            .objects
            .object(receipt.swing.victim)
            .filter(|r| r.is_unit() && Some(r.allocation) == receipt.victim_allocation)?;
        let display = u32::try_from(victim.fields.unit_displayid()?).ok()?;
        let attacker = s
            .objects
            .object(receipt.swing.attacker)
            .filter(|r| r.is_unit() && Some(r.allocation) == receipt.attacker_allocation)
            .map(|r| Owner {
                guid: receipt.swing.attacker,
                allocation: r.allocation,
            });
        Some(BloodInput {
            victim: Owner {
                guid: receipt.swing.victim,
                allocation: victim.allocation,
            },
            attacker,
            display,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn violence_callback_preserves_source_locale_cap_and_out_of_range_reset() {
        for (value, locale, want) in [
            (0, 0, 0),
            (1, 0, 1),
            (2, 0, 2),
            (3, 0, 2),
            (-1, 0, 2),
            (2, 1, 1),
            (1, 1, 1),
            (0, 1, 0),
            (-1, 1, 1),
            (9, 7, 2),
        ] {
            assert_eq!(violence(value, locale), want);
        }
    }
    #[test]
    fn source_blood_gate_excludes_text_flush_whiff_and_zero_damage_but_accepts_interrupt() {
        let receipt = MeleeReceipt {
            swing: AttackerState {
                attacker: 7,
                victim: 8,
                damage: 12,
                hit_info: 2,
                victim_state: 1,
                school: 0,
                absorb: 0,
                resist: 0,
                blocked: 0,
                melee_spell_id: 0,
            },
            text_only: false,
            natural: Some(3),
            attacker_allocation: Some(1),
            victim_allocation: Some(2),
        };
        assert!(receipt.bleeds());
        for state in [0, 2, 3, 5, 6, 7, 8] {
            let mut r = receipt.clone();
            r.swing.victim_state = state;
            assert!(!r.bleeds());
        }
        let mut r = receipt.clone();
        r.swing.victim_state = 4;
        assert!(r.bleeds());
        let mut r = receipt.clone();
        r.text_only = true;
        assert!(!r.bleeds());
        let mut r = receipt.clone();
        r.swing.hit_info = 0x80;
        assert!(!r.bleeds(), "critical alone is no connection");
        let mut r = receipt;
        r.swing.damage = 0;
        assert!(!r.bleeds());
    }
    #[test]
    fn violence_is_only_changed_by_its_actual_callback_word() {
        let mut level = ViolenceLevel::default();
        assert_eq!(level.0, 2);
        let change = |name: &str, new: &str| CvarChanged {
            name: name.into(),
            old: "2".into(),
            new: new.into(),
        };
        assert!(!level.changed(&change("unrelated", "0"), 0));
        assert_eq!(level.0, 2);
        assert!(level.changed(&change("VIOLENCELEVEL", "0"), 1));
        assert_eq!(level.0, 0);
        assert!(level.changed(&change("violenceLevel", "99"), 1));
        assert_eq!(level.0, 1);
        assert!(level.changed(&change("violenceLevel", "not a number"), 0));
        assert_eq!(level.0, 0);
    }
}
