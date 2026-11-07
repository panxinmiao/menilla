//! Adapted from pinned631. Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::ObjectFields;

/// Source go_anim::{go_state,substate_anim} with no animated handler attached.
/// The native static GO path currently reads this exact descriptor fallback.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResolvedState {
    pub(crate) state: u32,
    pub(crate) substate: Option<u16>,
}
impl ResolvedState {
    pub(crate) fn descriptor(fields: &ObjectFields) -> Self {
        let state = fields.gameobject_state().unwrap_or(0);
        Self {
            state,
            substate: match state {
                0 => Some(149),
                1 => Some(147),
                2 => Some(151),
                _ => None,
            },
        }
    }
}
pub(crate) const CORPSE_INTERACT_RANGE_SQ: f32 = 25.0;

/// `GAMEOBJECT_TYPE_GENERIC`: decoration whose highlightable slot is constant false (`0x5f47f0`),
/// so it never shows an interact cursor.
pub(crate) const GO_TYPE_GENERIC: i32 = 5;
/// The transport family, TRANSPORT(11), MAP_OBJECT(14) and MO_TRANSPORT(15): both strategy slots
/// are constant false (vtables `0x80ba58`, `0x80b710`, `0x80b798`; `+0x14` is `0x5f5c70` or
/// `0x5f48b0`), so a boat or elevator never shows a cursor, a tooltip or a right-click use.
const GO_TYPE_TRANSPORT: i32 = 11;
const GO_TYPE_MAP_OBJECT: i32 = 14;
const GO_TYPE_MO_TRANSPORT: i32 = 15;
/// The marker set, SPELL_FOCUS(8), DUEL_ARBITER(16), FISHINGHOLE(25) and AURA_GENERATOR(30):
/// mouseover slot `+0xc` constant true, highlightable slot `+0x14` constant false (vtables
/// `0x80b8a8`, `0x80bb68`, `0x80bbf8`, `0x80c2a0`). An anvil or a duel flag tooltips and brightens
/// but shows the plain pointer and ignores the right-click (`OnUse 0x5f8660` asks `+0x14`).
const GO_TYPE_SPELL_FOCUS: i32 = 8;
const GO_TYPE_DUEL_ARBITER: i32 = 16;
const GO_TYPE_FISHINGHOLE: i32 = 25;
const GO_TYPE_AURA_GENERATOR: i32 = 30;
/// The highest type the type factory's jump table (`0x5f76cc`) covers; 21 GUARDPOST has no case
/// and takes `default:` with every out-of-range type.
const GO_TYPE_MAX: i32 = 30;
const GO_TYPE_GUARDPOST: i32 = 21;

/// Whether the type factory gives this type its `default:` strategy (`0x5f76a0`): a static
/// placeholder (vtable `0x80b188`) whose `+0x14` (`0x5f36f0`) and `+0xc` both answer false, so the
/// object shows nothing. No 1.12 data sends such a type; the flag predicate alone would pass it.
fn strategy_is_default(type_id: i32) -> bool {
    type_id == GO_TYPE_GUARDPOST || !(0..=GO_TYPE_MAX).contains(&type_id)
}
/// `GAMEOBJECT_TYPE_TEXT` (9), a readable book or plaque: the Inspect magnifier (`0x5f5890`).
pub(crate) const GO_TYPE_TEXT: i32 = 9;
/// MAILBOX(19) (`0x5f6840`) and type 28 (`0x5f6e30`) show Mail; no 1.12 data uses type 28.
/// RITUAL(18) shows Mail here, where the reference gives it the base cursor: its own vtable
/// `0x80bd10` keeps `0x5f3070`.
const GO_TYPE_RITUAL: i32 = 18;
pub(crate) const GO_TYPE_MAILBOX: i32 = 19;
const GO_TYPE_28: i32 = 28;
/// `GAMEOBJECT_TYPE_FISHINGNODE` (17), the bobber: its strategy (vtable `0x80bc80`) overrides only
/// the highlightable slot.
pub(crate) const GO_TYPE_FISHINGNODE: i32 = 17;
/// `GAMEOBJECT_TYPE_CHAIR` (7): its own range predicate `0x5f5670` accepts within 3.0 yd
/// (`[0xc4d808]`, written only by `0x5f98b0` as 3.0 squared).
pub(crate) const GO_TYPE_CHAIR: i32 = 7;
/// `GAMEOBJECT_TYPE_QUESTGIVER` (2), TEXT (9), FLAGSTAND (24), FLAGDROP (26), MINIGAME (27): the
/// 5.5555553 yd range (`[0x80b07c]`, stored at `0x5f45c2`, `0x5f5852`, `0x5f6c12`, `0x5f6c72`,
/// `0x5f6cd2`).
const GO_RANGE_NEAR_SERVICE: f32 = 5.555_555_3;
/// The base handler's range (`[0x80b084]`, `0x5f2f67`, run first by every constructor).
const GO_RANGE_BASE: f32 = 5.0;
/// `GAMEOBJECT_TYPE_BINDER` (4): 10.0 yd (`[0x80b088]`, `0x5f478b`).
const GO_RANGE_BINDER: f32 = 10.0;
/// The chair's and the bobber's 100.0 yd (`[0x80b0b0]`, `0x5f562a`, `0x5f66d2`).
const GO_RANGE_FAR: f32 = 100.0;

/// A type's use range, `[handler+0xc]` (`0x5f2f50` stores 5.0 and nine types store another value
/// over it): the range `usable 0x5f3130` squares for its distance test and hands back. Type 21 and
/// any type above 30 take the static handler `0xc4d840`, which has none and whose slot 6
/// (`0x5f3700`) is never usable: 0.0.
const fn go_handler_range(type_id: i32) -> f32 {
    match type_id {
        2 | 9 | 24 | 26 | 27 => GO_RANGE_NEAR_SERVICE,
        4 => GO_RANGE_BINDER,
        GO_TYPE_CHAIR | GO_TYPE_FISHINGNODE => GO_RANGE_FAR,
        // AREADAMAGE stores a zeroed register (`0x5f4504`).
        12 => 0.0,
        0 | 1 | 3 | 5 | 6 | 8 | 10 | 11 | 13..=16 | 18..=20 | 22 | 23 | 25 | 28..=30 => {
            GO_RANGE_BASE
        }
        _ => 0.0,
    }
}

/// The range slot 6 hands back, which the walk to a too-far object stops short of (`0x5f86b0`):
/// `[handler+0xc]`, written before the opener spell's range (`0x5f32f4`) so that never reaches it.
/// The chair's replaces it with 3.0 (`0x5f569d`, `[0x80b0a0]`) only when its base test passed
/// (`0x5f5689 jne`); past that test it keeps the 100.0.
pub(crate) fn go_use_range(type_id: i32, base_passed: bool) -> f32 {
    if type_id == GO_TYPE_CHAIR && base_passed {
        3.0
    } else {
        go_handler_range(type_id)
    }
}

/// The squared distance the base test of `usable 0x5f3130` allows (`0x5f3346`): the handler's
/// range, or the maximum range of the spell that opens the object's lock (`0x5f3328`).
pub(crate) fn go_reach_sq(type_id: i32, opener_range: Option<f32>) -> f32 {
    let range = opener_range.unwrap_or_else(|| go_handler_range(type_id));
    range * range
}

/// The chair's seat test, 3.0 yd squared (`[0xc4d808]`, `0x5f571a`).
const CHAIR_SEAT_RANGE_SQ: f32 = 9.0;

/// Whether `dist_sq` passes `usable 0x5f3130`'s distance test, error 0xe1 otherwise: within
/// [`go_reach_sq`], equal and NaN passing (`0x5f336c`-`0x5f3379`). The chair then runs its own seat
/// test (`0x5f5670`), which is strict: `fcomp` at `0x5f571a` and `jnp` at `0x5f572b` succeed only
/// on C0 alone, so equal and NaN fail. Measured to the object, where the reference (seats from
/// `0x5f5760`) and vmangos (`GameObject.cpp:2231-2236`) measure to the nearest seat, so only a
/// multi-seat bench differs, by up to half its span.
pub(crate) fn go_in_reach(dist_sq: f32, type_id: i32, opener_range: Option<f32>) -> bool {
    go_base_in_reach(dist_sq, type_id, opener_range)
        && (type_id != GO_TYPE_CHAIR || dist_sq < CHAIR_SEAT_RANGE_SQ)
}

/// The base test alone (`0x5f3346`), before the chair's seat test.
pub(crate) fn go_base_in_reach(dist_sq: f32, type_id: i32, opener_range: Option<f32>) -> bool {
    dist_sq.is_nan() || dist_sq <= go_reach_sq(type_id, opener_range)
}

/// `usable 0x5f3130`'s state arm (`0x5f3392`-`0x5f33ac`), after the lock arm and ahead of the
/// distance test: without an opener spell, `GAMEOBJECT_STATE` 2 (`go+0x27c`) refuses with error
/// 0xe5, `ERR_USE_DESTROYED`. A spell that opens the lock skips it (`0x5f3315`).
pub(crate) fn go_destroyed(state: u32, opener_spell: bool) -> bool {
    state == benilla_formats::GO_STATE_ACTIVE_ALTERNATIVE && !opener_spell
}

/// Why `usable 0x5f3130`'s player arms, ahead of its lock and range arms, or the door's own slot
/// ahead of them (`0x5f4360`), refuse a GameObject. The cursor grays on any (the type's slot 6 at
/// `0x5f3093`, the Inspect and Mail cursors' `0x5f58a8`, `0x5f6858`), and the click raises
/// [`PlayerRefusal::error_key`] (`0x5f874b`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlayerRefusal {
    /// A door with autoClose resting opposite its start (`0x5f42f0`): error 0xe3.
    Moving,
    /// Dead or a ghost (`IsDeadOrGhost 0x605f30` at `0x5f315f`), for every type: error 0x7e.
    Dead,
    /// The player-control flag `[0xb4b3e4]` clear (`0x5f316e`): error 0x7f.
    LockedOut,
    /// Mounted (`0x5f31a8`) at an object without a `Lock.dbc` row (`0x5f8180`, a pointer test, so
    /// an all-empty row counts) that is no MAILBOX (`0x5f31bb`): error 0x19f.
    Mounted,
    /// Shapeshifted (`0x60e9f0` at `0x5f31e1`) into a form without flag `0x8` (`0x5f3210`), at an
    /// object without a lock row: error 0x1a0.
    Shapeshifted,
    /// `UNIT_FLAG_IN_COMBAT` (`0x5f3237`) at an object whose notInCombat column is set
    /// (`0x5f5970`): error 0x1a1.
    InCombat,
    /// `UNIT_FIELD_FLAGS` bit 31 (`0x5f3272`) at a chest or an object whose noDamageImmune column
    /// is set (`0x5f59a0`): error 0x169.
    Immune,
}

impl PlayerRefusal {
    /// The `DisplayError` key, `None` for 0x19f, whose `ERR_NOT_WHILE_MOUNTED` has no
    /// GlobalStrings text, so `0x4945b0` drops it unshown.
    pub(crate) fn error_key(self) -> Option<&'static str> {
        match self {
            PlayerRefusal::Moving => Some("ERR_USE_OBJECT_MOVING"),
            PlayerRefusal::Dead => Some("ERR_PLAYER_DEAD"),
            PlayerRefusal::LockedOut => Some("ERR_CLIENT_LOCKED_OUT"),
            PlayerRefusal::Mounted => None,
            PlayerRefusal::Shapeshifted => Some("ERR_NOT_WHILE_SHAPESHIFTED"),
            PlayerRefusal::InCombat => Some("ERR_NOT_IN_COMBAT"),
            PlayerRefusal::Immune => Some("ERR_USE_CANT_IMMUNE"),
        }
    }
}

/// `UNIT_FLAG_IN_COMBAT` (`[unit+0xa0]` bit 19, `0x5f323d`).
const UNIT_FLAG_IN_COMBAT: u32 = 0x8_0000;
/// `[unit+0xa0]` bit 31 (`0x5f3278`), which `0x5f3130` reads as immune.
const UNIT_FLAG_IMMUNE: u32 = 0x8000_0000;
/// `GAMEOBJECT_TYPE_DOOR` (0), whose handler (vtable `0x80b2a0`) puts `0x5f4360` in slot 6.
const GO_TYPE_DOOR: i32 = 0;
/// `GAMEOBJECT_TYPE_CHEST` (3), which `0x5f59a0` refuses while immune whatever its columns.
const GO_TYPE_CHEST: i32 = 3;

/// What `usable`'s player arms and the door's slot read: our player and the object.
pub(crate) struct GoUse<'a> {
    pub(crate) me: &'a ObjectFields,
    /// `[0xb4b3e4]` clear (`source player::OwnControlLost`).
    pub(crate) control_lost: bool,
    /// `SpellShapeshiftForm.dbc`'s rows, for the form's flag `0x8`.
    pub(crate) forms: Option<&'a std::collections::HashMap<u32, benilla_formats::ShapeshiftForm>>,
    pub(crate) go: &'a ObjectFields,
    pub(crate) state: ResolvedState,
    /// The template, for the columns; `None` in flight, which `0x5f8150` reads as 0.
    pub(crate) template: Option<&'a super::GoTemplate>,
    /// The object's `Lock.dbc` row exists (`0x5f8180`).
    pub(crate) has_lock_row: bool,
}

/// [`PlayerRefusal`] for our player at an object, in the reference's order.
pub(crate) fn go_player_refusal(u: &GoUse) -> Option<PlayerRefusal> {
    use super::GoColumn;
    let column = |id| u.template.map_or(0, |t| t.column(u.go, id));
    let go_type = u.go.gameobject_type_id();
    // The door's slot 6 runs ahead of `0x5f3130` (`0x5f4366`): with autoClose, a door that
    // starts open refuses at substate 1, one that starts closed at substate 3.
    if go_type == GO_TYPE_DOOR && column(GoColumn::AutoClose) != 0 {
        let blocked = if column(GoColumn::StartOpen) != 0 {
            147
        } else {
            149
        };
        if u.state.substate == Some(blocked) {
            return Some(PlayerRefusal::Moving);
        }
    }
    let me = u.me;
    if me.is_dead_or_ghost() {
        return Some(PlayerRefusal::Dead);
    }
    if u.control_lost {
        return Some(PlayerRefusal::LockedOut);
    }
    // A lock row skips the mount and form arms (`0x5f319c`).
    if !u.has_lock_row {
        if me.unit_mount_display_id() != 0 && go_type != GO_TYPE_MAILBOX {
            return Some(PlayerRefusal::Mounted);
        }
        let barred = u.forms.is_some_and(|forms| {
            forms
                .get(&u32::from(me.unit_shapeshift_form()))
                .is_some_and(|f| f.flags & 8 == 0)
        });
        if barred {
            return Some(PlayerRefusal::Shapeshifted);
        }
    }
    let flags = me.unit_flags();
    if flags & UNIT_FLAG_IN_COMBAT != 0 && column(GoColumn::NotInCombat) != 0 {
        return Some(PlayerRefusal::InCombat);
    }
    if flags & UNIT_FLAG_IMMUNE != 0
        && (go_type == GO_TYPE_CHEST || column(GoColumn::NoDamageImmune) != 0)
    {
        return Some(PlayerRefusal::Immune);
    }
    None
}

/// `GameObjectFlags` IN_USE (`0x1`) and NO_INTERACT (`0x10`), which `0x5f2f80` rejects together.
const GO_FLAG_IN_USE_OR_NO_INTERACT: u32 = 0x11;
/// `GO_FLAG_INTERACT_COND`: usable only while the per-player activate bit is set, the quest gate.
const GO_FLAG_INTERACT_COND: u32 = 0x4;
/// `GO_DYNFLAG_LO_ACTIVATE` in `GAMEOBJECT_DYN_FLAGS`, set per player by the server
/// (`GameObject::ActivateToQuest`); read only under `INTERACT_COND`.
const GO_DYNFLAG_ACTIVATE: u32 = 0x1;

/// The types whose highlightable slot `+0x14` is constant false, so `0x5f2f80` never runs.
fn strategy_never_highlightable(type_id: i32) -> bool {
    strategy_is_default(type_id)
        || matches!(
            type_id,
            GO_TYPE_GENERIC
                | GO_TYPE_TRANSPORT
                | GO_TYPE_MAP_OBJECT
                | GO_TYPE_MO_TRANSPORT
                | GO_TYPE_SPELL_FOCUS
                | GO_TYPE_DUEL_ARBITER
                | GO_TYPE_FISHINGHOLE
                | GO_TYPE_AURA_GENERATOR
                | GO_TYPE_AUCTIONHOUSE
                | GO_TYPE_CAPTURE_POINT
        )
}

/// `GAMEOBJECT_TYPE_AUCTIONHOUSE` (20): both slots false (`0x5f68a0`), so it shows nothing and
/// `OnUse` returns unsent (`0x5f8673`); the auctioneer players click is a unit.
const GO_TYPE_AUCTIONHOUSE: i32 = 20;
/// `GAMEOBJECT_TYPE_CAPTURE_POINT` (29): never a cursor (`0x5f6d40`), but a tooltip and brighten
/// when its highlight column `data[19]` is set (`0x5f6d80`), GENERIC's rule. No 1.12 data uses it.
const GO_TYPE_CAPTURE_POINT: i32 = 29;
/// Inputs of the two types whose `+0x14` is a predicate of its own rather than `0x5f2f80` or a
/// constant; the caller resolves them, and each is ignored for every other type.
#[derive(Clone, Copy, Default)]
pub(crate) struct GoOverrides {
    /// FISHINGNODE: the local player is channeling at this bobber.
    pub(crate) channel_owned: bool,
    /// MEETINGSTONE: this stone's area is the one we are queued at.
    pub(crate) meeting_stone_queued: bool,
}

/// `GAMEOBJECT_TYPE_MEETINGSTONE` (23): its `+0x14` (`0x5f6990`) is only
/// `template.data[2] != [0xb72038]`, the queued area; it never calls `0x5f2f80`.
pub(crate) const GO_TYPE_MEETINGSTONE: i32 = 23;

/// Whether a GameObject shows an interact cursor at all: `0x5f2f80` plus the per-type overrides.
/// An INTERACT_COND object passes only while the server has set its per-player activate bit: the
/// quest gate. The FISHINGNODE override (`0x5f6710`) compares our channel object, not
/// `CREATED_BY`, then runs the shared gate.
fn highlightable_flags(
    type_id: i32,
    flags: u32,
    dyn_flags: u32,
    reaction: Option<u8>,
    overrides: GoOverrides,
) -> bool {
    if strategy_never_highlightable(type_id) {
        return false;
    }
    if type_id == GO_TYPE_FISHINGNODE && !overrides.channel_owned {
        return false;
    }
    // MEETINGSTONE's slot replaces the shared gate, so none of the terms below apply to it.
    if type_id == GO_TYPE_MEETINGSTONE {
        return !overrides.meeting_stone_queued;
    }
    // The faction term (`0x5f3026`): the GameObject's reaction toward us must beat hostile. An
    // unresolved reaction passes, so a data gap never blanks the world.
    let ordinary_faction_ok = |r: Option<u8>| r.is_none_or(|r| r > 1);
    if type_id == GO_TYPE_TRAP {
        // TRAP inverts it (`0x5f2fc6`): highlightable only to whoever it is hostile to.
        if !reaction.is_none_or(|r| r == 1) {
            return false;
        }
    } else if !ordinary_faction_ok(reaction) {
        return false;
    }
    if flags & GO_FLAG_IN_USE_OR_NO_INTERACT != 0 {
        return false;
    }
    if flags & GO_FLAG_INTERACT_COND != 0 && dyn_flags & GO_DYNFLAG_ACTIVATE == 0 {
        return false;
    }
    true
}

/// `GAMEOBJECT_TYPE_TRAP` (6), the one type whose faction term is inverted.
const GO_TYPE_TRAP: i32 = 6;

/// A GameObject's reaction toward us on the 1/3/4 scale: the reference's `0x5f7fd0` → `0x606530` →
/// `0x606640` chain, the GameObject's template toward the player's. No faction is neutral
/// (`0x5f8025`); `None` when unresolvable, which callers pass. Only the template comparator runs:
/// every shipped GameObject faction (114, 35, 14 and 1375) resolves through it, so the reference's
/// reputation arm and a `GAMEOBJECT_CREATED_BY` creator's reaction are not applied.
pub(crate) fn go_reaction(
    factions: Option<&benilla_formats::FactionCatalog>,
    go_faction: u32,
    self_store: Option<&ObjectFields>,
) -> Option<u8> {
    if go_faction == 0 {
        return Some(benilla_formats::Reaction::Neutral as u8);
    }
    let catalog = factions?;
    let go_tpl = catalog.template(go_faction)?;
    let self_tpl = catalog.template(self_store?.unit_faction_template()?)?;
    Some(go_tpl.reaction_toward(self_tpl) as u8)
}

/// Whether a picked object becomes the mouseover at all (`[vtbl+0x54]`): false publishes the null
/// mouseover (`0x482985`), so no tooltip (`0x52aa20`), brighten (`0x4945e0`) or cursor. For a
/// GameObject it is the type's slot `+0xc` (`0x5f8620`), not the cursor's slot. `highlight_column`
/// is GENERIC's `data[1]` or CAPTURE_POINT's `data[19]` (`0x5f4830`, `0x5f6d80`); `None`, a
/// template not yet answered, reads eligible.
pub(crate) fn mouseover_eligible(
    type_id: i32,
    flags: u32,
    dyn_flags: u32,
    highlight_column: Option<bool>,
    reaction: Option<u8>,
    overrides: GoOverrides,
) -> bool {
    match type_id {
        GO_TYPE_TRANSPORT | GO_TYPE_MAP_OBJECT | GO_TYPE_MO_TRANSPORT => false,
        GO_TYPE_SPELL_FOCUS
        | GO_TYPE_DUEL_ARBITER
        | GO_TYPE_FISHINGHOLE
        | GO_TYPE_AURA_GENERATOR => true,
        GO_TYPE_GENERIC | GO_TYPE_CAPTURE_POINT => highlight_column.unwrap_or(true),
        // Every other type's `+0xc` forwards to its own `+0x14` (`0x5f9db0`).
        _ => highlightable_flags(type_id, flags, dyn_flags, reaction, overrides),
    }
}

/// [`highlightable_flags`] off a GameObject's descriptor; an absent `GAMEOBJECT_TYPE_ID` is the
/// wire default 0, DOOR. This slot gates the cursor, the right-click use (`OnUse 0x5f8660`) and
/// the pick's pass-2 priority (`0x480c90` via `0x5f8800`); the tooltip and the brighten follow the
/// mouseover slot, [`mouseover_eligible`].
pub(crate) fn go_highlightable(
    store: &ObjectFields,
    reaction: Option<u8>,
    overrides: GoOverrides,
) -> bool {
    highlightable_flags(
        store.gameobject_type_id(),
        store.gameobject_flags(),
        store.gameobject_dynamic_flags(),
        reaction,
        overrides,
    )
}

/// MEETINGSTONE's override for one stone, `template.data[2] == [0xb72038]`. `queued_area` is the
/// reference's global: 0 until the `SMSG_MEETINGSTONE_SETQUEUE` handler (`0x4ca230`) writes it
/// (zeroed at `0x4c9eec`). An unanswered template reads not queued; a `data[2]` of 0 matches the
/// unqueued 0, as in the reference.
pub(crate) fn meeting_stone_queued(area: Option<u32>, queued_area: u32) -> bool {
    area.is_some_and(|a| a == queued_area)
}

/// The FISHINGNODE override's input (`0x5f6710`): our `UNIT_FIELD_CHANNEL_OBJECT` is this
/// GameObject. False when either is unknown, as the reference answers false with no active player.
pub(crate) fn fishing_channel_owned(
    self_store: Option<&ObjectFields>,
    go_guid: Option<u64>,
) -> bool {
    match (self_store, go_guid) {
        (Some(s), Some(g)) => s.unit_channel_object() == Some(g),
        _ => false,
    }
}
