//! Pinned 63167449 name-cache core over canonical descriptors and packet debt.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Unit-name resolution. Descriptors carry no names: a player's answers `CMSG_NAME_QUERY` (by
//! guid), a creature's `CMSG_CREATURE_QUERY` (by template entry), a pet's or charm's
//! `CMSG_PET_NAME_QUERY` (by pet number), and which one applies is read off the descriptor as the
//! reference's `GetUnitName` (`0x609210`) reads it. Each key is asked once while in flight. A
//! refusal (a creature entry the server flagged unknown, `0x556e67`; a player's empty name,
//! `0x55f6f0`) is not an answer: its waiters read "unknown" and the next lookup that asks asks
//! again ([`super::query_cache`]). The `resolve` reads ask; the `peek` reads never do, and are what
//! a reader that runs every frame uses: the reference's per-frame readers read the unit's cached
//! record (`[unit+0xb30]`, `0x60934b`), which only a lookup with a callback fills (`0x604660`).
//!
//! Creature templates are kept on disk, as the reference's `creaturecache.wdb` is (the app-owned creature saved store);
//! player and pet names are never written to disk and are cleared at world entry, as the
//! reference's stores, built with persistence off, are (`0x554cd0`, `0x555740`).

use std::collections::HashMap;

use crossbeam_channel::Sender;
use log::debug;

use benilla_protocol::SessionEvent;
use benilla_protocol::guid;
use benilla_protocol::messages::ObjectFields;

use super::query_cache::{Ask, QueryCache};
use menilla_session::{ClientCommand, world::ObjectWorld};

pub(crate) mod creature_type;
pub(crate) mod live;
#[cfg(test)]
mod tests;

/// The creature template's `type_flags` dword from `SMSG_CREATURE_QUERY_RESPONSE`, cached by the
/// reference at `[CGUnit+0xb30] + 0x14`. Adjacent bits mean unrelated things, and the reference
/// gives each its own getter, so every consumer names the bit it reads:
///
/// | bit | reference getter | meaning |
/// |---|---|---|
/// | `0x1` | `0x529d15` | TAMEABLE |
/// | `0x2` | `0x605f70` | VISIBLE_TO_GHOSTS |
/// | `0x4` | `0x612530` | BOSS_MOB |
/// | `0x8` | `0x6125f0` | [`DO_NOT_PLAY_WOUND_ANIM`] |
/// | `0x10` | `0x612610` (inverted) | [`NO_FACTION_TOOLTIP`] |
/// | `0x20` | `0x623b70` | [`MORE_AUDIBLE`] |
/// | `0x40` | `0x60d840` | SPELL_ATTACKABLE / no harmful vertex colouring |
/// | `0x80` | `0x613230` = `CanInteractWhileDead` | INTERACT_WHILE_DEAD |
///
/// The names of `0x1`-`0x40` follow vmangos `CreatureDefines.h:146-152`.
pub(crate) mod type_flags {
    /// `0x8`: the reference skips the victim wound flinch for it (`0x60ea9f` in `0x60ea70`); the
    /// blood spurt and the floating combat text still play.
    pub(crate) const DO_NOT_PLAY_WOUND_ANIM: u32 = 0x8;

    /// `0x10`: the unit tooltip drops its faction line (`0x612610`, which returns it inverted).
    pub(crate) const NO_FACTION_TOOLTIP: u32 = 0x10;

    /// `0x20`: the pass-2 election keeps an off-screen creature ticking so its combat stays
    /// audible (`0x607da0`'s `0x623b70` arm).
    pub(crate) const MORE_AUDIBLE: u32 = 0x20;
}

/// The name cache: players by guid, creatures by template entry, pets by pet number.
#[derive(Default)]
pub(crate) struct NameCache {
    /// An empty wire name is a refusal: the server does not know the guid.
    players: QueryCache<u64, String>,
    /// `(race, class, gender)` from `SMSG_NAME_QUERY_RESPONSE`, the `$`-macro expander's fallback
    /// for an unstreamed subject (`0x506f70`). Present only when the server answered: a name
    /// learned otherwise (our own, seeded at login) has no entry, never a zero triple.
    player_traits: HashMap<u64, (u8, u8, u8)>,
    /// A refusal is an entry the server flagged unknown.
    creatures: QueryCache<u32, CreatureRecord>,
    /// No negative entry: the server answers for a live pet or says nothing.
    pets: QueryCache<u32, String>,
    /// The callbacks a player-name lookup that missed registered (`0x55f080`), by the guid it
    /// asked for, each once: the dedupe flag (`0x52af55`). Locked, so a build's lookup registers
    /// through a shared read.
    player_waits: std::sync::Mutex<Vec<(u64, NameCallback)>>,
}

/// A callback a player-name lookup registers on its miss, which the answer runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameCallback {
    /// The corpse plate's owner (`0x52af77` with `CGTooltip::OnCorpseOwnerName` `0x52afe0`).
    CorpsePlate,
    /// An unheld portrait registered 0x51a100; only a found answer marks it.
    Portrait,
    /// `UnitName` on a guid it holds no unit for, once the party pet record misses too
    /// (`0x5171d7`-`0x5171f5`), with `0x517290`: on a found name, `NotifyUnitNameUpdate`
    /// (`0x491a00`) over the guid, held or not.
    UnitName,
}

/// One cached creature template head.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CreatureRecord {
    pub(crate) name: String,
    pub(crate) subname: Option<String>,
    pub(crate) creature_type: u32,
    /// `CreatureFamily.dbc` id, 0 for anything not a tameable beast or warlock minion (the table
    /// has no row 0).
    pub(crate) pet_family: u32,
    /// Elite rank 0..4 as the template declares it; read it through [`gated_rank`].
    pub(crate) rank: u32,
    /// Read bit by bit through [`type_flags`].
    pub(crate) type_flags: u32,
    /// `CreatureSpellData.dbc` id of the abilities a tamed one brings (`[record+0x28]`), 0 for
    /// none: the studied-creature block's ability line (`0x529d56`).
    pub(crate) pet_spell_list: u32,
    pub(crate) civilian: bool,
    /// The tooltip's LEADER line (`0x6125c0`).
    pub(crate) racial_leader: bool,
    /// `CreatureDisplayInfo.dbc` id, the first of the template's display ids, 0 when it has none.
    /// The only model for a unit with no world object, such as a stabled pet; an on-screen unit's
    /// own `UNIT_FIELD_DISPLAYID` wins.
    pub(crate) display_id: u32,
}

/// The 1.12 client's creature-rank getter (`0x605620`): 0 before the record is queried and 0 for
/// any unit with a `UNIT_FIELD_PETNUMBER` (a charmed or enslaved unit), else the template rank.
/// `UnitClassification`, the tooltip's ELITE/BOSS word and `UnitLevel`'s world-boss -1 all read
/// through it, so every rank read here goes through this function. No store reads as not-a-pet.
pub(crate) fn gated_rank(rec: Option<&CreatureRecord>, store: Option<&ObjectFields>) -> u32 {
    match rec {
        Some(rec) if !store.is_some_and(|s| s.unit_is_pet_or_charm()) => rec.rank,
        _ => 0,
    }
}

/// Which cache names a unit and under which key: the branch of the reference's `GetUnitName`
/// (`0x609210`), which the combat log's `GetObjectName` (`0x6264e0`) also calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NameKey {
    /// The `OBJECT_FIELD_TYPE` player bit (`0x609232`): the name cache by guid.
    Player(u64),
    /// `UNIT_FIELD_PETNUMBER` non-zero (`0x609295`): the pet-name cache under that number.
    Pet(u32),
    /// `UNIT_FIELD_PETNUMBER` zero (`0x60929d`): the creature record under the descriptor's
    /// `OBJECT_FIELD_ENTRY` (`0x60b160`).
    Creature(u32),
}

impl NameKey {
    /// With a descriptor this is `0x609210` exactly: the pet number and entry are the unit's
    /// fields, not the guid's bits (a vmangos companion pet has a `HIGHGUID_PET` guid but
    /// `PETNUMBER` 0; a charmed creature has a `HIGHGUID_UNIT` guid and a pet number). Without
    /// one, the unit is not streamed: an unstreamed creature takes its entry from guid bits
    /// 24-47 (`guid::entry`), and a `HIGHGUID_PET` guid's slot is taken as the pet number, right
    /// only for a permanent pet.
    ///
    /// Deviation: for a guid it does not hold, the reference's combat-log namer (`0x6264e0`) asks
    /// the creature cache under guid bits 32-47 (`0x6265c4`-`0x6265e0`) for every guid whose top
    /// nibble is 0xf and whose bits 32-47 are nonzero, a game object's and a pet's included, and
    /// never the pet-name cache (only a held unit reaches it, `0x6092c7`). Here an unstreamed
    /// creature is keyed by its entry, a pet guid by its pet number in the pet-name cache and a
    /// game object's asks nothing, because on the servers in use (entry at bits 24-47) the
    /// reference's key names each after an unrelated creature.
    fn of(guid_val: u64, unit: Option<&ObjectFields>) -> Option<Self> {
        if guid::is_player(guid_val) {
            return Some(Self::Player(guid_val));
        }
        if !guid::is_creature_or_pet(guid_val) {
            return None;
        }
        match unit {
            // An entry of 0 has no key: the cache refuses it (`0x556aad`-`0x556ab6`).
            Some(unit) => match unit.unit_pet_number() {
                0 => unit.object_entry().filter(|&e| e != 0).map(Self::Creature),
                n => Some(Self::Pet(n)),
            },
            None => guid::pet_number(guid_val)
                .map(Self::Pet)
                .or_else(|| guid::entry(guid_val).map(Self::Creature)),
        }
    }
}

impl NameCache {
    /// The name for a guid; on a miss, asks once and returns `None`. The reference names a unit
    /// from its descriptor (`0x609210` reads `[unit+8]`, and `0x60b151` keys the creature cache
    /// by `[descriptor+0xc]`), so a streamed guid goes through [`Self::resolve_unit`] with its
    /// store, and only a guid that is not streamed falls to its bits ([`NameKey::of`]). A game
    /// object is `None` without a query.
    pub(crate) fn resolve(
        &self,
        objects: &ObjectWorld,
        guid_val: u64,
        ask: Ask<'_>,
    ) -> Option<&str> {
        self.resolve_unit(guid_val, objects.object(guid_val).map(|o| &o.fields), ask)
    }

    /// A lookup of `guid`'s name that missed registered `callback`, once (`0x55f080` with the
    /// dedupe flag).
    pub(crate) fn wait_for_player(&self, guid: u64, callback: NameCallback) {
        let mut waits = self
            .player_waits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !waits.contains(&(guid, callback)) {
            waits.push((guid, callback));
        }
    }

    /// The answer for `guid` landed, or refused it: the callbacks waiting on it, in the order they
    /// asked, spent either way.
    pub(crate) fn take_player_waits(&mut self, guid: u64) -> Vec<NameCallback> {
        let waits = self
            .player_waits
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut taken = Vec::new();
        waits.retain(|&(g, cb)| {
            let hit = g == guid;
            if hit {
                taken.push(cb);
            }
            !hit
        });
        taken
    }

    /// The player-name cache by guid, whatever the guid is: the reference's `0x55f080` on
    /// `0xc0e228`, which names a chat speaker (`0x49d560`), the summoner (`GetSummonConfirmSummoner`, `0x48b6a0`)
    /// and every roster, mail, auction and petition guid the server sends as a player's. A guid
    /// no player owns is asked and never answered. Read as `ask` says.
    pub(crate) fn resolve_player(&self, guid_val: u64, ask: Ask<'_>) -> Option<&str> {
        self.players
            .read(guid_val, ask, |commands| {
                Self::send_player(guid_val, commands)
            })
            .map(String::as_str)
    }

    fn send_player(guid_val: u64, commands: &Sender<ClientCommand>) {
        debug!("names: asking player name (guid {guid_val})");
        let _ = commands.send(ClientCommand::NameQuery { guid: guid_val });
    }

    /// The name for a unit keyed off its descriptor, as `GetUnitName` (`0x609210`) reads it: a
    /// player's and a pet's caches are asked (`0x60925e`, `0x6092c7`), a creature's record is only
    /// read, as `[unit+0xb30]` (`0x60934b`), which the unit's create and entry change fill
    /// ([`Self::lookup_fields`], [`Self::resolve_creature`] with [`Ask::Event`]). A creature with no descriptor, which
    /// `GetUnitName` never sees, is asked by its guid bits, as the combat log's namer does
    /// (`0x6265e0`).
    pub(crate) fn resolve_unit(
        &self,
        guid_val: u64,
        unit: Option<&ObjectFields>,
        ask: Ask<'_>,
    ) -> Option<&str> {
        self.resolve_fields(guid_val, unit, ask)
    }

    /// [`Self::resolve_unit`] for a descriptor not yet attached to an entity, as a create block
    /// holds it.
    pub(crate) fn resolve_fields(
        &self,
        guid_val: u64,
        unit: Option<&ObjectFields>,
        ask: Ask<'_>,
    ) -> Option<&str> {
        match NameKey::of(guid_val, unit)? {
            NameKey::Player(guid_val) => self.resolve_player(guid_val, ask),
            NameKey::Pet(pet_number) => self.resolve_pet(pet_number, guid_val, ask),
            NameKey::Creature(entry) if unit.is_some() => {
                self.creatures.get(entry).map(|r| r.name.as_str())
            }
            NameKey::Creature(entry) => self.resolve_creature(entry, guid_val, ask),
        }
    }

    /// A unit's create (`0x5fb880`): every cache its name comes from looked up with a callback,
    /// a player's name by `GetUnitName` right after `PostInit` (`0x5dec09`, `0x5dec12`), and the
    /// display resolve's creature record ([`Self::ask_creature_record`]). A refusal is asked again
    /// at once, as the reference's next lookup does.
    pub(crate) fn lookup_fields(
        &self,
        guid_val: u64,
        unit: &ObjectFields,
        commands: &Sender<ClientCommand>,
    ) {
        if let Some(NameKey::Player(_) | NameKey::Pet(_)) = NameKey::of(guid_val, Some(unit)) {
            self.resolve_fields(guid_val, Some(unit), Ask::Event(commands));
        }
        self.ask_creature_record(guid_val, unit, commands);
    }

    /// The display resolve's ask (`0x60afb0`, at `0x60b15b`): the creature record by the
    /// descriptor's entry, for a creature or a pet alone, type mask 9 (`0x60b134`), so never for a
    /// player.
    pub(crate) fn ask_creature_record(
        &self,
        guid_val: u64,
        unit: &ObjectFields,
        commands: &Sender<ClientCommand>,
    ) {
        // A descriptor with no mask reads 0, which is not 9: no ask.
        if unit.object_type_mask() != Some(9) {
            return;
        }
        if let Some(entry) = unit.object_entry() {
            self.resolve_creature(entry, guid_val, Ask::Event(commands));
        }
    }

    /// There is no negative answer: vmangos sends nothing when the guid is not a live pet with
    /// that number (`PetHandler.cpp:190-192`).
    fn resolve_pet(&self, pet_number: u32, guid: u64, ask: Ask<'_>) -> Option<&str> {
        self.pets
            .read(pet_number, ask, |commands| {
                Self::send_pet(pet_number, guid, commands)
            })
            .map(String::as_str)
    }

    fn send_pet(pet_number: u32, guid: u64, commands: &Sender<ClientCommand>) {
        debug!("names: asking pet name (pet {pet_number})");
        let _ = commands.send(ClientCommand::PetNameQuery { pet_number, guid });
    }

    /// The name for a creature template `entry`; `guid` is 0 when no spawn is known, since the
    /// server answers by entry alone. Read as `ask` says.
    pub(crate) fn resolve_creature(&self, entry: u32, guid: u64, ask: Ask<'_>) -> Option<&str> {
        self.creatures
            .read(entry, ask, |commands| {
                Self::send_creature(entry, guid, commands)
            })
            .map(|r| r.name.as_str())
    }

    fn send_creature(entry: u32, guid: u64, commands: &Sender<ClientCommand>) {
        debug!("names: asking creature name (entry {entry})");
        let _ = commands.send(ClientCommand::CreatureQuery { entry, guid });
    }

    /// Record a player-name answer; an empty name is a refusal (`0x55f6f0`). `traits` is `None` for
    /// a name learned without `SMSG_NAME_QUERY_RESPONSE`, and then clears any traits filed for the
    /// guid, since they belonged to the name being replaced.
    pub(crate) fn insert_player(&mut self, guid: u64, name: String, traits: Option<(u8, u8, u8)>) {
        match traits.filter(|_| !name.is_empty()) {
            Some(t) => self.player_traits.insert(guid, t),
            None => self.player_traits.remove(&guid),
        };
        if name.is_empty() {
            self.players.refuse(guid);
        } else {
            self.players.insert(guid, name);
        }
    }

    /// The reference's world-session wipe (`0x555740`; `0x5557ad call 0x560400` for the player
    /// cache): every `DBCache` whose persistence byte `[cache+0x39]` is 0 is cleared, which is
    /// `'WNAM'` (player names, ctor `0x554cd0`), `'WGLD'`, `'WPNM'` (pet names) and `'WPTN'`.
    /// Called at world entry, before the login seeds our own name. The player cache's nodes go
    /// with their callbacks, none of them run (`0x560400`), so no wait outlives the session.
    pub(crate) fn clear_world_session(&mut self) {
        self.players.clear();
        self.player_traits.clear();
        self.pets.clear();
        self.free_store_callbacks();
    }

    /// The teardown's free of the lookups' callbacks, running none (`0x55f990`).
    pub(crate) fn free_store_callbacks(&mut self) {
        self.player_waits
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// The creature-template store, the one [`crate::wdb`] saves.
    pub(crate) fn creature_store(&self) -> &QueryCache<u32, CreatureRecord> {
        &self.creatures
    }

    pub(crate) fn creature_store_mut(&mut self) -> &mut QueryCache<u32, CreatureRecord> {
        &mut self.creatures
    }

    /// `(race, class, gender)` for a player guid the name query has answered for.
    pub(crate) fn player_traits(&self, guid: u64) -> Option<(u8, u8, u8)> {
        self.player_traits.get(&guid).copied()
    }

    /// Record a pet-name answer, keyed by pet number.
    pub(crate) fn insert_pet(&mut self, pet_number: u32, name: String) {
        self.pets.insert(pet_number, name);
    }

    /// Forget a pet's name and its in-flight mark so the next resolve asks again: a rename
    /// arrives only as a bumped `UNIT_FIELD_PET_NAME_TIMESTAMP`, never as the name.
    pub(crate) fn forget_pet(&mut self, pet_number: u32) {
        self.pets.evict(pet_number);
    }

    /// Record a creature-name answer; `None` is a refusal (an entry the server flagged unknown).
    pub(crate) fn insert_creature(&mut self, entry: u32, record: Option<CreatureRecord>) {
        match record {
            Some(record) => self.creatures.insert(entry, record),
            None => {
                self.creatures.refuse(entry);
            }
        }
    }

    /// Whether the server refused the player's name, an empty name answered for the guid, and
    /// nothing has asked for it since.
    pub(crate) fn player_answered_unknown(&self, guid: u64) -> bool {
        self.players.answered_unknown(guid)
    }

    /// The cached subname, the title line under a creature's name.
    pub(crate) fn creature_subname(&self, entry: u32) -> Option<&str> {
        self.creatures.get(entry)?.subname.as_deref()
    }

    /// The cached template record. Key it by the descriptor's `OBJECT_FIELD_ENTRY`, never the
    /// guid's entry slot, as the reference does (`0x60b160`). On `None` each consumer picks its own
    /// default as the reference's getters do: `MORE_AUDIBLE` fails closed (`0x623b70`),
    /// `DO_NOT_PLAY_WOUND_ANIM` fails open (`0x6125f0`).
    pub(crate) fn creature_record(&self, entry: u32) -> Option<&CreatureRecord> {
        self.creatures.get(entry)
    }

    /// The cached `CreatureType.dbc` id; the TAB-target scan treats `None` as targetable.
    pub(crate) fn creature_type(&self, entry: u32) -> Option<u32> {
        Some(self.creatures.get(entry)?.creature_type)
    }

    /// Forget the in-flight player-name asks a disconnect may have dropped; player names stay, pet
    /// names go with the spawns they named. The creature store is saved, so [`crate::wdb`] clears
    /// its asks.
    pub(crate) fn clear_pending(&mut self) {
        self.players.clear_pending();
        self.pets.clear();
    }
}

impl NameCache {
    /// Drop a player's cached name and traits so the next resolve re-asks: the reference's
    /// remove-by-key for `SMSG_INVALIDATE_PLAYER` (`0x555600` into `0x560170`).
    pub(crate) fn invalidate_player(&mut self, guid: u64) {
        self.players.evict(guid);
        self.player_traits.remove(&guid);
    }
}

/// The original name handler's calls, in the order it makes them after filing
/// the record. Auxiliary owners run at the name handler; notice debts join the
/// packet's lane and fire after its handlers, before the next packet. A missing
/// owner remains an explicit unbound debt rather than a completed callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameDebt {
    PortraitLanded { guid: u64 },
    BattlefieldAnswered { guid: u64 },
    DialogsAnswered { guid: u64 },
    TradeAnswered { guid: u64 },
    ChatNameLanded { guid: u64 },
    AuctionNameLanded { guid: u64 },
    PlateRelease { guid: u64 },
    TooltipUnit { guid: u64 },
    PlateGate { guid: u64 },
    Signal { guid: u64, signal: NameSignal },
    CorpsePlate,
}
impl NameDebt {
    /// Source FieldNotice writes are queued until this packet's lane flush;
    /// other variants are the name handler's direct auxiliary-owner calls.
    pub fn is_notice(self) -> bool {
        matches!(
            self,
            Self::PlateRelease { .. }
                | Self::TooltipUnit { .. }
                | Self::PlateGate { .. }
                | Self::Signal { .. }
                | Self::CorpsePlate
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameSignal {
    UnitNameUpdate,
    UnitClassificationChanged,
}
impl NameSignal {
    pub fn event_name(self) -> &'static str {
        match self {
            Self::UnitNameUpdate => "UNIT_NAME_UPDATE",
            Self::UnitClassificationChanged => "UNIT_CLASSIFICATION_CHANGED",
        }
    }
}

/// NotifyUnitNameUpdate: tooltip refresh, name gate, then each token's signal.
/// This intentionally has no PlateRelease; an answer's callback adds it first.
pub(crate) fn name_update(guid: u64) -> [NameDebt; 3] {
    [
        NameDebt::TooltipUnit { guid },
        NameDebt::PlateGate { guid },
        NameDebt::Signal {
            guid,
            signal: NameSignal::UnitNameUpdate,
        },
    ]
}
fn name_answered(guid: u64) -> impl Iterator<Item = NameDebt> {
    std::iter::once(NameDebt::PlateRelease { guid }).chain(name_update(guid))
}

fn holds(objects: &ObjectWorld, guid: u64) -> bool {
    objects.object(guid).is_some_and(|object| object.is_unit())
}
fn matching(objects: &ObjectWorld, pick: impl Fn(&ObjectFields) -> bool) -> Vec<u64> {
    let mut units: Vec<_> = objects
        .objects()
        .filter(|(_, object)| object.is_unit() && pick(&object.fields))
        .map(|(guid, _)| guid)
        .collect();
    // names::net::HeldUnits orders these by guid, not listed/render order.
    units.sort_unstable();
    units
}

impl NameCache {
    /// The four name handlers. Call ahead of other PlayerName consumers: the
    /// cache is already committed when any returned callback reads it. Preserve
    /// direct-call and packet-notice phases (`NameDebt::is_notice`); neither
    /// phase may wait until a whole frame's event vector has already advanced.
    /// SavedAnswer belongs to the file owner and is deliberately not consumed.
    pub(crate) fn apply_event(
        &mut self,
        event: &SessionEvent,
        objects: &ObjectWorld,
    ) -> Option<Vec<NameDebt>> {
        let mut debt = Vec::new();
        match event {
            SessionEvent::PlayerName {
                guid,
                name,
                race,
                class,
                gender,
            } => {
                let waited = self.players.get(*guid).is_none();
                let found = !name.is_empty() && waited;
                let callbacks = self.take_player_waits(*guid);
                self.insert_player(
                    *guid,
                    name.clone(),
                    Some((*race as u8, *class as u8, *gender as u8)),
                );
                if waited {
                    debt.extend([
                        NameDebt::BattlefieldAnswered { guid: *guid },
                        NameDebt::DialogsAnswered { guid: *guid },
                        NameDebt::TradeAnswered { guid: *guid },
                    ]);
                }
                if found {
                    debt.extend([
                        NameDebt::ChatNameLanded { guid: *guid },
                        NameDebt::AuctionNameLanded { guid: *guid },
                    ]);
                }
                if found && holds(objects, *guid) {
                    debt.extend(name_answered(*guid));
                }
                for callback in callbacks.into_iter().filter(|_| found) {
                    match callback {
                        NameCallback::CorpsePlate => debt.push(NameDebt::CorpsePlate),
                        NameCallback::Portrait => {
                            debt.push(NameDebt::PortraitLanded { guid: *guid })
                        }
                        NameCallback::UnitName if holds(objects, *guid) => {
                            debt.extend(name_update(*guid));
                        }
                        NameCallback::UnitName => debt.push(NameDebt::Signal {
                            guid: *guid,
                            signal: NameSignal::UnitNameUpdate,
                        }),
                    }
                }
            }
            SessionEvent::PetName { pet_number, name } => {
                let found = !name.is_empty() && self.pets.get(*pet_number).is_none();
                self.insert_pet(*pet_number, name.clone());
                if found && *pet_number != 0 {
                    for guid in matching(objects, |f| f.unit_pet_number() == *pet_number) {
                        debt.extend(name_answered(guid));
                    }
                }
            }
            SessionEvent::CreatureName { entry, name, .. } => {
                let found = name.is_some() && self.creatures.get(*entry).is_none();
                file_creature(event.clone(), self);
                if found {
                    for guid in matching(objects, |f| f.object_entry() == Some(*entry)) {
                        debt.extend(name_answered(guid));
                        debt.push(NameDebt::Signal {
                            guid,
                            signal: NameSignal::UnitClassificationChanged,
                        });
                    }
                }
            }
            SessionEvent::InvalidatePlayer { guid } => self.invalidate_player(*guid),
            _ => return None,
        }
        Some(debt)
    }
}

/// A saved CreatureName record is installed through the same helper, with no
/// live unit callback or query. WDB owns the original bytes and realm header.
pub(crate) fn file_creature(event: SessionEvent, names: &mut NameCache) {
    if let SessionEvent::CreatureName {
        entry,
        name,
        subname,
        creature_type,
        pet_family,
        rank,
        type_flags,
        pet_spell_list,
        display_id,
        civilian,
        racial_leader,
    } = event
    {
        names.insert_creature(
            entry,
            name.map(|name| CreatureRecord {
                name,
                subname,
                creature_type: creature_type.unwrap_or(0),
                pet_family,
                rank,
                type_flags,
                pet_spell_list,
                display_id,
                civilian,
                racial_leader,
            }),
        );
    }
}
