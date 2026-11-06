//! Units by role and a scene holding them, to ask the relation functions of.

use std::collections::HashMap;

use benilla_formats::{FactionCatalog, FactionTemplate};

use benilla_protocol::ObjectFields;

use super::{RelUnit, Relations};
use crate::client::group::GroupRoster;
use crate::client::reputations::Reputations;
type Factions = std::sync::Arc<FactionCatalog>;

/// `UNIT_FIELD_FLAGS`: player-controlled, immune to players, PvP, not selectable.
pub(crate) const PC: u32 = 0x8;
pub(crate) const IMMUNE_TO_PLAYER: u32 = 0x100;
pub(crate) const PVP: u32 = 0x1000;
pub(crate) const NOT_SELECTABLE: u32 = 1 << 25;
/// `PLAYER_FLAGS`: ghost, free-for-all, contested.
pub(crate) const GHOST: u32 = 0x10;
pub(crate) const FFA: u32 = 0x80;
pub(crate) const CONTESTED: u32 = 0x100;

/// Templates 1 (Human) and 2 (Orc), as `corpse_fixture` has them, and 3, a Human-side guard
/// flagged `0x1000`, which turns on a contested player.
pub(crate) const HUMAN: u32 = 1;
pub(crate) const ORC: u32 = 2;
pub(crate) const GUARD: u32 = 3;

/// The three templates' catalog: Human and the guard friendly to each other, both hostile to Orc.
pub(crate) fn factions() -> Factions {
    let tpl = |faction, flags, group_mask, friend_group_mask, enemy_group_mask| FactionTemplate {
        faction,
        flags,
        group_mask,
        friend_group_mask,
        enemy_group_mask,
        ..Default::default()
    };
    std::sync::Arc::new(FactionCatalog::from_rows(
        HashMap::from([
            (HUMAN, tpl(1, 0, 3, 2, 12)),
            (ORC, tpl(2, 0, 5, 4, 10)),
            (GUARD, tpl(3, 0x1000, 3, 2, 12)),
        ]),
        HashMap::new(),
    ))
}

/// A player-controlled Human Warrior of this template: race and class 1, the bytes a reputation
/// slot's masks test (`0x4d5512`), where a 0 would test bit 31.
pub(crate) fn player(guid: u64, template: u32) -> RelUnit {
    RelUnit {
        guid,
        is_player: true,
        flags: PC,
        template: Some(template),
        race: 1,
        class: 1,
        ..Default::default()
    }
}

/// A creature of this template that nobody controls.
pub(crate) fn creature(guid: u64, template: u32) -> RelUnit {
    RelUnit {
        guid,
        template: Some(template),
        ..Default::default()
    }
}

/// A pet: a player-controlled creature that `owner` created, on its template.
pub(crate) fn pet_of(guid: u64, owner: &RelUnit) -> RelUnit {
    RelUnit {
        guid,
        flags: PC,
        template: owner.template,
        created_by: owner.guid,
        ..Default::default()
    }
}

/// `u` in the duel `arbiter` on `team`, its countdown over.
pub(crate) fn duelling(u: RelUnit, arbiter: u64, team: u32) -> RelUnit {
    RelUnit {
        duel_arbiter: arbiter,
        duel_team: team,
        ..u
    }
}

/// `u` with these `PLAYER_FLAGS` bits set.
pub(crate) fn flagged(u: RelUnit, player_flags: u32) -> RelUnit {
    RelUnit {
        player_flags: u.player_flags | player_flags,
        ..u
    }
}

/// `u` with these `UNIT_FIELD_FLAGS` bits set.
pub(crate) fn with_flags(u: RelUnit, flags: u32) -> RelUnit {
    RelUnit {
        flags: u.flags | flags,
        ..u
    }
}

/// A human warrior player of template 1, race and class as `UNIT_FIELD_BYTES_0` carries them.
pub(crate) fn human_warrior(guid: u64) -> RelUnit {
    RelUnit {
        race: 1,
        class: 1,
        ..player(guid, HUMAN)
    }
}

/// A descriptor carrying what [`RelUnit::of`] reads: `OBJECT_FIELD_TYPE` (2),
/// `UNIT_FIELD_CHARMEDBY` (10), `_CREATEDBY` (14), `_FACTIONTEMPLATE` (35), `_FLAGS` (46),
/// `PLAYER_DUEL_ARBITER` (188), `PLAYER_FLAGS` (190) and `PLAYER_DUEL_TEAM` (196).
pub(crate) fn store_of(u: &RelUnit) -> ObjectFields {
    let lo = |g: u64| g as u32;
    let hi = |g: u64| (g >> 32) as u32;
    let mut pairs = vec![
        (2, if u.is_player { 0x19 } else { 0x09 }),
        (10, lo(u.charmed_by)),
        (11, hi(u.charmed_by)),
        (14, lo(u.created_by)),
        (15, hi(u.created_by)),
        (46, u.flags),
    ];
    pairs.extend(u.template.map(|t| (35, t)));
    if u.is_player {
        pairs.extend([
            (188, lo(u.duel_arbiter)),
            (189, hi(u.duel_arbiter)),
            (190, u.player_flags),
            (196, u.duel_team),
        ]);
    }
    ObjectFields::from_pairs(&pairs)
}

/// The active player and whatever else a test holds, with the tables they are judged by.
pub(crate) struct Scene {
    pub(crate) units: HashMap<u64, RelUnit>,
    pub(crate) factions: Option<Factions>,
    pub(crate) reputations: Reputations,
    pub(crate) roster: GroupRoster,
    pub(crate) me: u64,
}

impl Scene {
    /// `me` held and active, judged by `factions`.
    pub(crate) fn new(me: RelUnit, factions: Option<Factions>) -> Self {
        let mut scene = Self {
            units: HashMap::new(),
            factions,
            reputations: Reputations::default(),
            roster: GroupRoster::default(),
            me: me.guid,
        };
        scene.hold(me);
        scene
    }

    /// Hold `u` in the object manager, and hand it back.
    pub(crate) fn hold(&mut self, u: RelUnit) -> RelUnit {
        self.units.insert(u.guid, u);
        u
    }

    /// Put these guids in the party slots.
    pub(crate) fn party(&mut self, members: &[u64]) {
        self.roster.party = members.to_vec();
    }

    /// The relation functions over the scene.
    pub(crate) fn rel(&self) -> Relations<'_> {
        Relations {
            factions: self.factions.as_deref(),
            reputations: &self.reputations,
            me: Some(self.me),
            roster: Some(&self.roster),
            units: &self.units,
        }
    }
}

pub(crate) fn stormwind_fixture(
    chain: &mut benilla_formats::Chain,
    total: i32,
) -> (Factions, u32, Reputations) {
    const STORMWIND: u32 = 72;
    let catalog = benilla_formats::load_faction_catalog(chain).expect("Faction.dbc");
    let template = (1u32..4096)
        .find(|&id| catalog.template(id).is_some_and(|t| t.faction == STORMWIND))
        .expect("a Stormwind template");
    let info = catalog
        .reputation_faction(STORMWIND)
        .expect("Stormwind has a reputation slot");
    let slot = usize::try_from(info.rep_index).expect("a slot index");
    let mut reps = vec![(0u8, 0i32); slot + 1];
    reps[slot].1 = total - info.base_for(1, 1);
    (
        std::sync::Arc::new(catalog),
        template,
        Reputations::from_slots(reps),
    )
}
