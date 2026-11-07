//! Pinned631 ui_aura derivation over canonical descriptors.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{AuraClock, AuraDurations};
use crate::client::{
    actions::{PlayerActions, Spells},
    relations::{LiveRelations, RelUnit, Relations},
};
use benilla_formats::SpellCatalog;
use benilla_protocol::{
    messages::{
        PartyMemberStatsInfo, PetActionEntry, UnitAuraSlot, AURA_FLAG_CANCELABLE,
        UNIT_AURA_POSITIVE_SLOTS,
    },
    ObjectFields,
};
use benilla_ui::script::{AuraListRead, AuraRead, AuraState, TrackingState};
use menilla_session::world::ObjectWorld;
use std::collections::HashMap;
/// Borrow the actual PetBar book; absence is an absent owner, never a synthesized empty pet.
#[derive(Clone, Copy)]
pub(crate) struct PetBookView<'a> {
    pub has_bar: bool,
    pub spells: &'a [PetActionEntry],
}
/// One aura as `UnitBuff 0x519500` and `UnitDebuff 0x5198f0` return it for a unit not the player:
/// no duration, which the 1.12 wire carries for the player alone.
fn unit_aura_state(catalog: Option<&SpellCatalog>, input: &AuraInput) -> AuraState {
    let &AuraInput {
        slot,
        spell_id,
        count,
        flags,
        level,
        raid_listed,
        vision_hidden,
    } = input;
    let display = catalog.and_then(|cat| cat.get(spell_id));
    AuraState {
        spell_id,
        slot,
        name: display.map(|d| d.name.clone()),
        icon: display.and_then(|d| d.icon.clone()),
        count,
        level,
        debuff_type: display
            .zip(catalog)
            .and_then(|(d, cat)| cat.dispel_name(d))
            .map(str::to_string),
        duration: 0.0,
        expiration_time: 0.0,
        helpful: slot < UNIT_AURA_POSITIVE_SLOTS,
        cancelable: flags & AURA_FLAG_CANCELABLE != 0,
        // `untilCancelled` is the player cache record's alone (`0xbc6040` `+0xc`).
        until_cancelled: false,
        until_cancelled_unknown: false,
        channeled: display.is_some_and(|d| d.attributes_ex & SPELL_ATTR_EX_IS_CHANNELED != 0),
        raid_listed,
        vision_hidden,
    }
}

/// What one aura of a unit's list is built from: its slot, spell, stack count, `AURAFLAGS` nibble,
/// `AURALEVELS` byte, `raidFilter` verdict ([`RaidFilter`]) and vision verdict ([`vision_hides`]).
/// A list is a pure function of these and the spell catalog.
#[derive(Clone, Copy, Debug, PartialEq)]
struct AuraInput {
    slot: u8,
    spell_id: u32,
    count: u8,
    flags: u8,
    level: u8,
    raid_listed: bool,
    vision_hidden: bool,
}

/// `IsAuraDisplayable`'s vision test (`0x519873`-`0x5198b8`): a spell whose `RequiredAuraVision`
/// is set shows only while the active player exists and bit `value - 1` of its
/// `PLAYER_FIELD_BYTES2` byte 1 is set, the shift's count taken mod 32 and its low byte tested
/// (`0x5198a8`-`0x5198b6`). `vision` is that byte, `None` with no active player (`0x51989a`). A
/// spell the catalog lacks keeps the display filter's deviation and shows.
fn vision_hides(catalog: Option<&SpellCatalog>, spell_id: u32, vision: Option<u8>) -> bool {
    let need = catalog
        .and_then(|c| c.get(spell_id))
        .map_or(0, |d| d.required_aura_vision);
    if need == 0 {
        return false;
    }
    let bit = (1u32 << (need.wrapping_sub(1) & 31)) as u8;
    vision.is_none_or(|v| v & bit == 0)
}

/// What a unit's auras are read against: the spell catalog, the `raidFilter` books
/// ([`RaidFilter`]) and the active player's `PLAYER_FIELD_BYTES2` byte 1 ([`vision_hides`]),
/// `None` with no active player.
#[derive(Clone, Copy)]
struct AuraReadCtx<'a> {
    catalog: Option<&'a SpellCatalog>,
    raid: RaidFilter<'a>,
    vision: Option<u8>,
}

/// One slot's aura of a unit's list as the walks read it, each fact derived as it is asked for:
/// its slot, spell, stack count, `AURAFLAGS` nibble and `AURALEVELS` byte, read against `ctx`. A
/// test's [`AuraInput`] is every fact of one ([`AuraInput::of`]), so the live walk and a whole
/// list are one derivation.
struct SlotAura<'a> {
    slot: u8,
    spell_id: u32,
    count: u8,
    flags: u8,
    level: u8,
    ctx: AuraReadCtx<'a>,
}

impl AuraRead for SlotAura<'_> {
    fn helpful(&self) -> bool {
        self.slot < UNIT_AURA_POSITIVE_SLOTS
    }
    fn vision_hidden(&self) -> bool {
        vision_hides(self.ctx.catalog, self.spell_id, self.ctx.vision)
    }
    fn raid_listed(&self) -> bool {
        self.ctx
            .raid
            .keeps(self.ctx.catalog, self.slot, self.spell_id)
    }
    fn state(&self) -> AuraState {
        unit_aura_state(self.ctx.catalog, &AuraInput::of(self))
    }
    fn key(&self) -> (u32, u8, u8) {
        (self.spell_id, self.level, self.count)
    }
}

impl AuraInput {
    /// Every fact `a` answers.
    fn of(a: &SlotAura) -> Self {
        AuraInput {
            slot: a.slot,
            spell_id: a.spell_id,
            count: a.count,
            flags: a.flags,
            level: a.level,
            raid_listed: a.raid_listed(),
            vision_hidden: a.vision_hidden(),
        }
    }
}

/// A unit's auras as `UnitBuff 0x519500`, `UnitDebuff 0x5198f0` and the tooltip's
/// `SetUnitBuff 0x534ac0` read them: ascending slot within each half, no durations, through the
/// display filter, every one whatever the unit gate says ([`buffs_visible_on`]), which the list
/// carries beside them.
fn store_slots<'a>(
    store: &'a ObjectFields,
    ctx: AuraReadCtx<'a>,
) -> impl Iterator<Item = SlotAura<'a>> + 'a {
    store
        .unit_auras()
        .filter(move |a| shown_in_aura_ui(ctx.catalog, a.spell_id))
        .map(move |a| SlotAura {
            slot: a.slot,
            spell_id: a.spell_id,
            count: a.stacks,
            flags: a.flags,
            level: a.level,
            ctx,
        })
}

/// A roster record's aura block as the two bindings' roster walk reads it (`0x519763`-`0x5197d2`,
/// `0x519b53`-`0x519bc5`): ascending slot, the display filter and its vision test (`0x51979f`,
/// `0x519b8f`), no unit gate and no `AURAFLAGS`, which the record does not hold. The stack count is always 1
/// (`0x51980f`, `0x519c2d`), nothing is cancelable, and the level is 0, what `SetUnitBuff` passes
/// for a record (`0x534da8`).
fn record_slots<'a>(
    slots: impl Iterator<Item = (u8, u16)> + 'a,
    ctx: AuraReadCtx<'a>,
) -> impl Iterator<Item = SlotAura<'a>> + 'a {
    slots
        .map(|(slot, spell)| (slot, u32::from(spell)))
        .filter(move |&(_, spell)| spell != 0 && shown_in_aura_ui(ctx.catalog, spell))
        .map(move |(slot, spell_id)| SlotAura {
            slot,
            spell_id,
            count: 1,
            flags: 0,
            level: 0,
            ctx,
        })
}

/// Where one unit's list is read from, as `UnitBuff 0x519500` finds it: the object its token
/// resolves (`0x51955e`), else a roster record (`0x519595` → `0x519735`). The lent host's walk
/// reads it as the call runs ([`AuraLive`]); a test reads it whole ([`UnitAuraSource::list`]).
pub(crate) struct UnitAuraSource<'a> {
    from: AuraFrom<'a>,
    ctx: AuraReadCtx<'a>,
}

enum AuraFrom<'a> {
    /// The live unit's slots, and `UnitBuff`'s unit gate on it.
    Object {
        guid: u64,
        store: &'a ObjectFields,
        gate: &'a dyn Fn(u64, &ObjectFields) -> bool,
    },
    /// A roster record's block in `records`, which has no gate (`0x519735`); none without a
    /// roster.
    Record {
        guid: u64,
        records: Option<&'a HashMap<u64, PartyMemberStatsInfo>>,
    },
}

impl<'a> UnitAuraSource<'a> {
    /// `guid`'s list: off `store`, its object, gated through `gate`; else, when its roster record
    /// may stand in (`record_ok`), off its record in `records`; `None` for neither, as
    /// `UnitBuff`'s roster walk finds nothing for a guid with no record.
    fn of(
        guid: u64,
        store: Option<&'a ObjectFields>,
        record_ok: bool,
        records: Option<&'a HashMap<u64, PartyMemberStatsInfo>>,
        gate: &'a dyn Fn(u64, &ObjectFields) -> bool,
        ctx: AuraReadCtx<'a>,
    ) -> Option<Self> {
        let from = match store {
            Some(store) => AuraFrom::Object { guid, store, gate },
            None if record_ok => AuraFrom::Record { guid, records },
            None => return None,
        };
        Some(Self { from, ctx })
    }

    /// Each aura in ascending slot, until `visit` answers `true`.
    fn each(&self, mut visit: impl FnMut(&SlotAura<'a>) -> bool) {
        match self.from {
            AuraFrom::Object { store, .. } => {
                for a in store_slots(store, self.ctx) {
                    if visit(&a) {
                        return;
                    }
                }
            }
            AuraFrom::Record {
                guid,
                records: Some(records),
            } => {
                let slots = crate::client::group::roster_aura_slots_in(records, guid);
                for a in record_slots(slots, self.ctx) {
                    if visit(&a) {
                        return;
                    }
                }
            }
            AuraFrom::Record { records: None, .. } => {}
        }
    }

    /// `UnitBuff`'s unit gate: the object's ([`buffs_visible_on`]); a record's is open.
    fn gate(&self) -> bool {
        match self.from {
            AuraFrom::Object { guid, store, gate } => gate(guid, store),
            AuraFrom::Record { .. } => true,
        }
    }
}

impl AuraListRead for UnitAuraSource<'_> {
    fn buffs_visible(&self) -> bool {
        self.gate()
    }
    fn find(&self, visit: &mut dyn FnMut(&dyn AuraRead) -> bool) {
        self.each(|a| visit(a));
    }
}

/// What a set `raidFilter` keeps, the same test on the live walk and the record's (`UnitBuff`
/// `0x51967b`, `0x5197a8`; `UnitDebuff` `0x519a1a`; the tooltip's `0x534c6c`, `0x534d6b`,
/// `0x534fec`): a buff the player could cast (`0x4b3870`), a debuff the player can dispel
/// (`0x4b3920`). Read off the player's book and the pet's as they stand at the call.
#[derive(Clone, Copy, Default)]
struct RaidFilter<'a> {
    /// The player's known spells, the bits at `[0xb710fc]` that every learn sets (`0x4b2603`), and
    /// the dispel list `0xb71118` the learns append ([`PlayerActions::dispels`]).
    book: Option<&'a PlayerActions>,
    /// The pet bar, whose book `0xb6f098` `0x4b3870` scans when the player does not know the spell
    /// (`0x4b38a0`).
    pet: Option<PetBookView<'a>>,
}

impl RaidFilter<'_> {
    /// Whether `spell_id` is in the pet's book: a bar word's spell that passes the book's add gate
    /// (`0x4b2f90`, `ui_pet_book`), while the bar is up.
    fn in_pet_book(&self, catalog: Option<&SpellCatalog>, spell_id: u32) -> bool {
        self.pet.filter(|pet| pet.has_bar).is_some_and(|pet| {
            pet.spells.iter().any(|e| {
                e.action() == spell_id
                    && catalog
                        .and_then(|c| c.get(spell_id))
                        .is_some_and(|d| d.in_pet_book())
            })
        })
    }

    /// The verdict on the aura in `slot`: the buff test on the first 32, the debuff test after.
    fn keeps(&self, catalog: Option<&SpellCatalog>, slot: u8, spell_id: u32) -> bool {
        let Some(d) = catalog.and_then(|c| c.get(spell_id)) else {
            // Both tests read the row, which the walks require first (`0x519669`, `0x4b38ca`).
            return false;
        };
        if slot >= UNIT_AURA_POSITIVE_SLOTS {
            // `0x4b3920(Dispel)`, the row's `+0x10` (`0x519a1c`).
            return self.book.is_some_and(|b| b.dispels.contains(&d.dispel));
        }
        // `0x4b3870`: known or in the pet's book (`0x4b3893`, `0x4b38a0`), then `AttributesEx3`
        // bit `0x4000` clear (`0x4b38cf`), the first effect not aimed at the caster
        // (`ImplicitTargetA` 1, `0x4b38d4`), and no effect of 35, 119, 128, 129 or 27, the party,
        // pet and area auras and the persistent area aura (`0x4b38e5`-`0x4b3902`).
        (self.book.is_some_and(|b| b.spells.contains(&spell_id))
            || self.in_pet_book(catalog, spell_id))
            && d.attributes_ex3 & 0x4000 == 0
            && d.effect_implicit_target_a[0] != TARGET_SELF
            && !d
                .effects
                .iter()
                .any(|e| matches!(e, 0x23 | 0x77 | 0x80 | 0x81 | 0x1b))
    }
}

/// `TARGET_UNIT_CASTER` (vmangos `SpellDefines.h:26`), the first effect's target that fails the
/// buff test (`0x4b38d4`).
const TARGET_SELF: u32 = 1;

/// `UnitBuff 0x519500`'s unit-level gate, before any slot: a unit's buffs are listed only if it
/// has `UNIT_FLAG_AURAS_VISIBLE` or the uncharmed player can assist it (`0x5195aa`-`0x5195f7`),
/// else every index is nil; `UnitDebuff` and `GameTooltip:SetUnitBuff` have no gate. vmangos sets
/// the flag for Detect Magic (`UnitDefines.h:572`) and for a GM viewer (`Object.cpp:765-766`), so
/// it is read as received.
fn buffs_visible_on(rel: &Relations, unit: &RelUnit, me: Option<&RelUnit>) -> bool {
    if unit.flags & UNIT_FLAG_AURAS_VISIBLE != 0 {
        return true;
    }
    // While charmed you assist nobody (`0x5195f1`-`0x5195f7`); with no player, nobody either.
    me.is_some_and(|me| me.charmed_by == 0 && rel.can_assist(me, unit))
}

/// `UNIT_FIELD_FLAGS` bit 27, `0x08000000` (`0x5195b6`).
const UNIT_FLAG_AURAS_VISIBLE: u32 = 0x0800_0000;

/// `AttributesEx & 0x4` (vmangos `SpellDefines.h:834`), the cancel gate's DBC arm (`0x4e4a10`).
const SPELL_ATTR_EX_IS_CHANNELED: u32 = 0x4;

/// `GetPlayerBuff`'s second return, cache record `+0xc`, set by `BuildBuffRecord 0x4e44b0` when
/// `DurationIndex` names an infinite `SpellDuration.dbc` row, base < 0 and per level <= 0
/// (`0x4e456e`-`0x4e457a`), or no row (`0x4e4580`); or when the aura is not cancelable and an
/// effect is an area aura, `0x23`, `0x77`, `0x80` or `0x81` (`0x4e4588`-`0x4e45be`).
/// `BuffFrame.lua:124` then shows no countdown. Deviation: on a catalog miss the reference keeps
/// the record's stale value (`0x4e4533`, `0x4e4550` skip the write); this answers from the joined
/// expiry, because a stale value is no mechanism to reproduce. `None` is that miss: the call reads
/// the expiry ([`AuraState::until_cancelled_unknown`]).
pub(super) fn until_cancelled(
    display: Option<&benilla_formats::SpellDisplay>,
    duration_row: Option<&benilla_formats::SpellDuration>,
    cancelable: bool,
) -> Option<bool> {
    let d = display?;
    let permanent = match duration_row {
        Some(row) => row.base_ms < 0 && row.per_level_ms <= 0,
        // A negative, out-of-range or empty `DurationIndex`: all three reach `0x4e4580`.
        None => true,
    };
    Some(
        permanent
            || (!cancelable
                && d.effects
                    .iter()
                    .any(|e| matches!(e, 0x23 | 0x77 | 0x80 | 0x81))),
    )
}

/// The filter of every aura display, the player's bar and other units' rows alike: never-display
/// and tracking spells are hidden. The player's rebuild tests the attributes
/// (`0x4e42b6`-`0x4e42c8`), then diverts a tracking aura to the tracking global instead of the
/// cache (`0x4e42d6`-`0x4e4308`); `IsAuraDisplayable 0x519860` hides both from other units' rows.
/// Deviation: on other units' rows an id the catalog lacks stays visible, because every wire id is
/// a real spell and failing closed would blank every aura on a catalog failure; the reference
/// skips one there (`[0xc0d78c]`), though its player cache inserts one, as here.
pub(super) fn shown_in_aura_ui(catalog: Option<&SpellCatalog>, spell_id: u32) -> bool {
    catalog
        .and_then(|c| c.get(spell_id))
        .is_none_or(|d| !d.hidden_from_aura_bar() && !d.tracking_aura())
}

/// The player's tracking aura, the reference's global `0xbc6378`: the rebuild's ascending walk
/// overwrites it per tracking aura, so the last wins (`0x4e4302`), after the attribute test; a
/// catalog miss cannot be told apart and goes to the bar. Read by `GetTrackingTexture`,
/// `CancelTrackingBuff` and `GameTooltip:SetTrackingSpell` ([`UiScript::set_tracking`]).
pub(super) fn tracking_state_of(
    catalog: Option<&SpellCatalog>,
    occupied: &[UnitAuraSlot],
) -> Option<TrackingState> {
    occupied.iter().rev().find_map(|a| {
        let d = catalog.and_then(|c| c.get(a.spell_id))?;
        (!d.hidden_from_aura_bar() && d.tracking_aura()).then(|| TrackingState {
            spell_id: a.spell_id,
            name: Some(d.name.clone()),
            icon: d.icon.clone(),
            cancelable: a.flags & AURA_FLAG_CANCELABLE != 0,
        })
    })
}

/// The borrowed tables and books read at this exact call.
pub(crate) struct AuraViews<'a> {
    pub spells: Option<&'a Spells>,
    pub book: Option<&'a PlayerActions>,
    pub pet: Option<PetBookView<'a>>,
}
impl AuraViews<'_> {
    pub(crate) fn read<T>(
        &self,
        guid: u64,
        store: Option<&ObjectFields>,
        record_ok: bool,
        records: Option<&HashMap<u64, PartyMemberStatsInfo>>,
        relations: &LiveRelations<'_>,
        me: Option<&ObjectFields>,
        f: impl FnOnce(Option<&UnitAuraSource<'_>>) -> T,
    ) -> T {
        let ctx = AuraReadCtx {
            catalog: self.spells.map(|s| &s.catalog),
            raid: RaidFilter {
                book: self.book,
                pet: self.pet,
            },
            vision: me.map(ObjectFields::player_aura_vision),
        };
        let rel = relations.get();
        let viewer = relations
            .me_guid()
            .zip(me)
            .map(|(g, s)| relations.unit_of(g, s));
        let gate = |guid: u64, unit: &ObjectFields| {
            buffs_visible_on(&rel, &relations.unit_of(guid, unit), viewer.as_ref())
        };
        let source = UnitAuraSource::of(guid, store, record_ok, records, &gate, ctx);
        f(source.as_ref())
    }
}
/// No unit list is cached or pushed: each getter walks the held descriptor or actual group record.
pub(crate) struct AuraLive<'a> {
    pub objects: &'a ObjectWorld,
    pub views: AuraViews<'a>,
    pub relations: &'a LiveRelations<'a>,
    pub records: Option<&'a HashMap<u64, PartyMemberStatsInfo>>,
    pub durations: &'a AuraDurations,
    pub clock: Option<AuraClock>,
}
impl AuraLive<'_> {
    pub(crate) fn read(&self, guid: u64, read: &mut dyn FnMut(Option<&dyn AuraListRead>)) -> bool {
        let me = self
            .objects
            .active_player()
            .and_then(|g| self.objects.object(g))
            .map(|r| &r.fields);
        let store = self.objects.object(guid).map(|r| &r.fields);
        self.views.read(
            guid,
            store,
            true,
            self.records,
            self.relations,
            me,
            |source| read(source.map(|s| s as &dyn AuraListRead)),
        );
        true
    }
    pub(crate) fn answer_live(&self, ask: &mut benilla_ui::script::live::LiveAsk<'_>) -> bool {
        ask.answer(|q: &benilla_ui::script::PlayerBuffExpiry| {
            let clock = self.clock?;
            Some(
                self.durations
                    .expiry(q.slot, clock.stamp_now(), clock.reading.ui_now),
            )
        })
    }
}
