//! Actual accepted results meet actual M2 AH/CAH keys here, independently of audio output.
//! No damage calculation, synthetic hits, animation clock or source asset access.
use std::collections::BTreeMap;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttackOwner {
    Player(u64),
    Creature(u64),
}
#[derive(Clone, Copy, Debug)]
pub struct ContactResult {
    pub victim: u64,
    pub damage: f32,
    pub absorbed: f32,
    pub immune: bool,
    pub melee: bool,
    pub critical: Option<bool>,
    pub crushing: bool,
}
impl ContactResult {
    pub fn damaging_melee(self) -> bool {
        self.melee && !self.immune && self.damage.is_finite() && self.damage > 0.
    }
    pub fn injury_vocal(self) -> bool {
        self.damaging_melee() && self.absorbed <= 0.
    }
}
#[derive(Clone, Copy, Debug)]
pub struct ContactReceipt {
    pub attacker: u64,
    pub attack: AttackOwner,
    pub instance: u64,
    pub ident: [u8; 4],
    pub position: [f32; 3],
    pub result: ContactResult,
}
struct Accepted {
    attacker: u64,
    instance: Option<u64>,
    results: Vec<ContactResult>,
    contacted: bool,
}
#[derive(Default)]
pub struct Contacts {
    accepted: BTreeMap<AttackOwner, Accepted>,
}
impl Contacts {
    pub fn clear(&mut self) {
        self.accepted.clear();
    }
    pub fn accept(&mut self, owner: AttackOwner, attacker: u64, results: Vec<ContactResult>) {
        let accepted = Accepted {
            attacker,
            instance: None,
            results,
            contacted: false,
        };
        match owner {
            AttackOwner::Player(_) => {
                self.accepted.entry(owner).or_insert(accepted);
            }
            AttackOwner::Creature(_) => {
                self.accepted.insert(owner, accepted);
            }
        }
        while self.accepted.len() > 256 {
            self.accepted.pop_first();
        }
    }
    pub fn retain_creatures(&mut self, mut live: impl FnMut(u64) -> bool) {
        self.accepted.retain(|owner, _| match owner {
            AttackOwner::Creature(id) => live(*id),
            _ => true,
        });
    }
    pub fn marker(
        &mut self,
        owner: AttackOwner,
        instance: u64,
        ident: [u8; 4],
        position: [f32; 3],
    ) -> Vec<ContactReceipt> {
        let Some(accepted) = self.accepted.get_mut(&owner) else {
            return Vec::new();
        };
        if accepted.instance.is_some_and(|old| old != instance) {
            return Vec::new();
        }
        accepted.instance = Some(instance);
        if !matches!(&ident, b"$AH0" | b"$AH1" | b"$AH2" | b"$AH3" | b"$CAH") || accepted.contacted
        {
            return Vec::new();
        }
        accepted.contacted = true;
        let attacker = accepted.attacker;
        std::mem::take(&mut accepted.results)
            .into_iter()
            .map(|result| ContactReceipt {
                attacker,
                attack: owner,
                instance,
                ident,
                position,
                result,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepted_results_wait_for_real_contact_and_never_replay() {
        let mut c = Contacts::default();
        let owner = AttackOwner::Creature(7);
        let hit = ContactResult {
            victim: 0,
            damage: 3.,
            absorbed: 0.,
            immune: false,
            melee: true,
            critical: Some(false),
            crushing: false,
        };
        c.accept(owner, 7, vec![hit]);
        assert!(c.marker(owner, 2, *b"$CSS", [0.; 3]).is_empty());
        assert!(c.marker(owner, 3, *b"$CAH", [0.; 3]).is_empty());
        let r = c.marker(owner, 2, *b"$CAH", [0.; 3]);
        assert_eq!(r.len(), 1);
        assert!(r[0].result.damaging_melee());
        assert!(c.marker(owner, 2, *b"$CAH", [0.; 3]).is_empty());
        c.accept(
            owner,
            7,
            vec![ContactResult {
                melee: false,
                ..hit
            }],
        );
        assert!(!c.marker(owner, 4, *b"$AH0", [0.; 3])[0]
            .result
            .damaging_melee());
        c.accept(
            owner,
            7,
            vec![ContactResult {
                damage: 0.,
                absorbed: 3.,
                ..hit
            }],
        );
        assert!(!c.marker(owner, 5, *b"$AH0", [0.; 3])[0]
            .result
            .damaging_melee());
    }
}
