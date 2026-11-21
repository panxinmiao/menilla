//! Slot transitions, zone walk and channel command routing from Benilla
//! ui_chat/edit.rs, channels.rs, input/channel.rs and recruitment.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_formats::{AreaTableCatalog, ChatChannelsCatalog};
use benilla_ui::script::{s_str_to_int, ChannelCommand};
use menilla_session::ClientCommand;

const AREA_FLAG_TRADE_CHANNEL: u32 = 0x08;
const AREA_FLAG_CAPITAL: u32 = 0x100;
const AREA_FLAG_CITY_NAME_ROW: u32 = 0x200;

pub(super) fn city_word(areas: &AreaTableCatalog) -> Option<&str> {
    areas
        .rows_in_order()
        .map(|(_, row)| row)
        .find(|r| r.flags & AREA_FLAG_CITY_NAME_ROW != 0)
        .map(|r| r.name.as_str())
}
/// The client refuses an eleventh channel (`0x49b9c0: cmp ecx,0xa`); the boot-seeded
/// `CHANNEL1`-`CHANNEL10` colour rows are the same ten (`0x4982c0`).
pub(crate) const MAX_CHANNELS: usize = 10;

/// The joined channels as the reference's slot array at `[0xb4fe04]` (stride `0xa0`, number at
/// `+0x00`): `/N` is slot N. The allocator `0x49b980` reuses the first free entry before growing,
/// and a leave zeroes the number in place (`0x49bbd0`), so no other channel is renumbered and a
/// hole answers "not joined" (`0x49bf30`).
#[derive(Default)]
pub(crate) struct ChannelState {
    /// Slot `i` is channel number `i + 1`; a freed record stays, so the numbers above it do not
    /// move. Never longer than [`MAX_CHANNELS`].
    pub joined: Vec<SlotRecord>,
    /// `ChatChannels.dbc`: it composes the auto-join names and names a slot's row by its id.
    /// Empty without an install.
    pub channels: benilla_formats::ChatChannelsCatalog,
    pub zone: Option<u32>,
    pub guild_id: Option<u32>,
    pub recruitment_owed: bool,
    pub dirty: bool,
    /// The `ZONECHANNELS` mask, the reference's `ds:0xb6e5e0`, bit `1 << (ChannelID - 1)`: seeded
    /// from the chat cache (`0x498d83`) or the `INITIAL` rows (`0x4997fc`), set by a confirmed join
    /// (`0x49bbaf`) and cleared only by an explicit leave (`0x49f10a`), never the walk's LEAVE.
    /// Never derive it from the roster: each saved window's channel bits are ANDed with it, so an
    /// empty roster would save every window without its channels.
    ///
    /// `None` until the login reads the file: the reference's ready flag `ds:0xb6e5c8`, set by the
    /// cache loader (`0x499a18`) and tested first by the walk (`0x49a219`); the saver writes
    /// nothing from `None`.
    pub zone_mask: Option<u32>,
    /// The chat cache's `CHANNELS` list as the slots gave it when the session's end cleared them
    /// ([`Self::cache_channels`]): the reference's writer reads the live slots at teardown
    /// (`0x499b90`-`0x499bb1`), and ours are cleared a frame before the flush. `None` while the
    /// slots are live: from the login's seat and from any slot's claim on.
    pub ended_custom: Option<Vec<String>>,
    /// The chat cache's `CHANNELS` names still to join, the reference's deferred-join list
    /// (`0xb4fdd8` count, `0xb4fddc` names): the walk's third pass registers and joins each with
    /// id 0 after the zone channels (`0x49a5b4`-`0x49a675`), then frees the list (`0x49a692`).
    pub deferred_joins: Vec<String>,
    /// The zone-defense flag `0x49bd50` stores (`0xb6e5dc`), the world-state readout's `Type` 1
    /// gate. Only a confirm (`0x49bbbf`) and a free (`0x49bc41`) recompute it, so it holds
    /// through a rename, a suspend or a pending join.
    pub defense_channel: bool,
    /// Each slot's instance number (`+0x98`), stored by the join notice's confirm (`0x49bb20`) and
    /// written by no allocator, so a freed and reused slot keeps the last one; the session's end
    /// frees the array.
    pub instances: [u32; MAX_CHANNELS],
}

/// One slot, the reference's `[0xb4fe04] + n*0xa0` record, in the fields this client uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChannelSlot {
    /// `+0x04`, the current name; the zone walk renames it in place.
    pub name: String,
    /// `+0x94`, the `ChatChannels.dbc` ChannelID the allocator stored (`0x49ba01`, `0x49baf9`): the
    /// walk's row for a zone channel, the join's matched row, 0 for a custom channel.
    pub id: u32,
    /// `+0x9c`, the slot's state.
    pub state: SlotState,
}

/// One record of the slot array: a channel holds it, or the free `0x49bbd0` zeroed its number and
/// name and kept its `+0x94` (`0x49bc1b`-`0x49bc35`), which the walk's by-id lookup `0x49bef0`
/// still matches, as it tests no number (`0x49bf10`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SlotRecord {
    Held(ChannelSlot),
    Freed { id: u32 },
}

impl SlotRecord {
    /// The channel holding the record; `None` for a freed one.
    pub(crate) fn held(&self) -> Option<&ChannelSlot> {
        match self {
            SlotRecord::Held(slot) => Some(slot),
            SlotRecord::Freed { .. } => None,
        }
    }

    fn held_mut(&mut self) -> Option<&mut ChannelSlot> {
        match self {
            SlotRecord::Held(slot) => Some(slot),
            SlotRecord::Freed { .. } => None,
        }
    }

    /// `+0x94`, held or freed.
    pub(crate) fn id(&self) -> u32 {
        match self {
            SlotRecord::Held(slot) => slot.id,
            SlotRecord::Freed { id } => *id,
        }
    }
}

impl From<ChannelSlot> for SlotRecord {
    fn from(slot: ChannelSlot) -> Self {
        SlotRecord::Held(slot)
    }
}

/// The reference's per-slot state (`+0x9c`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotState {
    /// `0`, confirmed by the server's `YOU_JOINED` (`0x49bb8b`): the one state the by-number
    /// lookups (`0x49be50`, `0x49bf30`), the lists and the walk's LEAVE (`0x49a35e`) take.
    Confirmed,
    /// `1`, the join sent and not yet confirmed: the allocator's state (`0x49ba0f`, `0x49bb05`).
    Pending,
    /// `2`, renamed with its re-join pending (`0x49bcd3`, in the rename `0x49bc50`): the confirming
    /// `YOU_JOINED` carries the `YOU_CHANGED` token, "Changed Channel: [%s]".
    Renamed,
    /// `3`, suspended (`0x49bcf0`): the row stopped applying, in 1.12 data a city-only channel
    /// outside a capital. The record and number survive, and `YOU_LEFT` carries the `SUSPENDED`
    /// token (`0x49c0e0`), which keeps the window's registration.
    Suspended,
}

impl ChannelSlot {
    /// A slot the allocator fills: `name`, row `id`, state 1 (`0x49b9e0`-`0x49ba0f`).
    pub(crate) fn pending(name: &str, id: u32) -> Self {
        ChannelSlot {
            name: name.to_string(),
            id,
            state: SlotState::Pending,
        }
    }
}

/// `id`'s `ZONECHANNELS` bit, `1 << (ChannelID - 1)`; nothing outside `1..=32` has one.
pub(crate) fn zone_bit(id: u32) -> u32 {
    if id == 0 || id > 32 {
        0
    } else {
        1 << (id - 1)
    }
}

impl ChannelState {
    /// An explicit leave clears the bit (`0x49f10a`/`0x49f11a` in leave-by-name `0x49ee70`) of the
    /// slot carrying the wire name, in any state (`0x49f0f4`), by that slot's id.
    pub(crate) fn note_zone_channel_left(&mut self, name: &str) {
        let Some(id) = self.slot(name).map(|s| s.id) else {
            return;
        };
        if let Some(mask) = &mut self.zone_mask {
            let previous = *mask;
            *mask &= !zone_bit(id);
            self.dirty |= *mask != previous;
        }
    }

    /// The custom channels the chat cache's header lists (`0x499b90`-`0x499bb1`): every slot with
    /// a number (`0x499b90`), in state 0 (`0x499b9f`) and with row id 0 (`0x499baa`), in slot
    /// order; a custom channel whose join the server has not confirmed is not written. After the
    /// session's end, the slots as it found them.
    pub(crate) fn cache_channels(&self) -> Vec<String> {
        let mut names = self
            .ended_custom
            .clone()
            .unwrap_or_else(|| self.live_custom_channels());
        for pending in &self.deferred_joins {
            if !names.iter().any(|name| name.eq_ignore_ascii_case(pending)) {
                names.push(pending.clone());
            }
        }
        names
    }

    fn live_custom_channels(&self) -> Vec<String> {
        self.joined
            .iter()
            .filter_map(SlotRecord::held)
            .filter(|s| s.state == SlotState::Confirmed && s.id == 0)
            .map(|s| s.name.clone())
            .collect()
    }

    /// The session's end clears the slots: the cache's list is kept as they give it, unless they
    /// are already clear.
    pub(crate) fn end_session_slots(&mut self) {
        if !self.joined.is_empty() {
            self.ended_custom = Some(self.live_custom_channels());
        }
        self.joined.clear();
        self.defense_channel = false;
        self.zone = None;
        self.guild_id = None;
        self.recruitment_owed = true;
        self.instances = [0; MAX_CHANNELS];
    }

    /// Whether the mask carries `id`'s bit, the walk's live predicate `0x49a494`.
    pub(crate) fn zone_row_wanted(&self, id: u32) -> bool {
        self.zone_mask.is_some_and(|mask| mask & zone_bit(id) != 0)
    }

    /// `ParseChannelKey` (`0x49e880`), the channel argument of leave-by-name and the admin verbs: a
    /// nonzero `SStrToInt` names a confirmed slot (`0x49be50`), and a hole, an out-of-range number
    /// or a slot in another state make the whole call a no-op (`None`). Anything else is already
    /// the wire name.
    pub(crate) fn channel_key(&self, arg: &str) -> Option<String> {
        match s_str_to_int(arg) {
            0 => Some(arg.to_string()),
            n => self.confirmed_slot_name(n).map(str::to_string),
        }
    }

    /// The by-number getter `0x49be50`: slot `n`'s name when it is in range, not a hole, and in
    /// state 0; below 1, past the end, a hole or another state is `None`.
    fn confirmed_slot_name(&self, n: i32) -> Option<&str> {
        usize::try_from(n)
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| self.joined.get(i))
            .and_then(SlotRecord::held)
            .filter(|slot| slot.state == SlotState::Confirmed)
            .map(|slot| slot.name.as_str())
    }

    /// Rename a slot in place at send time, the reference's `0x49bc50` from the walk (`0x49a3dc`):
    /// the server's `YOU_LEFT` for the old name then finds no slot (`0x49be90`), its args default
    /// (`0x49b12f`), and the stock `ChatFrame_OnEvent` returns before its `YOU_LEFT` arm deletes
    /// the window's channel registration (`ChatFrame.lua:1382-1384`), which nothing re-adds.
    pub(crate) fn rename_slot(&mut self, old: &str, new: &str) -> Option<u32> {
        let n = self.number_of(old)?;
        let slot = self.joined[n as usize - 1].held_mut()?;
        slot.name = new.to_string();
        // `0x49bcd3`: `(old == 3) ? 1 : 2`. A suspended slot comes back as a pending join, so its
        // notice reads `YOU_JOINED`; any other is a rename awaiting its re-join.
        slot.state = if slot.state == SlotState::Suspended {
            SlotState::Pending
        } else {
            SlotState::Renamed
        };
        Some(n)
    }

    /// Suspend the slot holding `name` (`0x49bcf0`): the LEAVE has gone, and keeping the record
    /// makes the returning notice `SUSPENDED`, so the window keeps its registration.
    pub(crate) fn suspend_slot(&mut self, name: &str) -> Option<u32> {
        let n = self.number_of(name)?;
        self.joined[n as usize - 1].held_mut()?.state = SlotState::Suspended;
        Some(n)
    }

    /// The `YOU_JOINED` arm's confirm (`0x49c0c2` → `0x49bb20`): the first slot of the name not in
    /// state 0 (`0x49bb43`-`0x49bb6c`) takes state 0 (`0x49bb8b`) and its id's mask bit
    /// (`0x49bbaf`); a name with no such slot changes nothing, so no notice creates a slot. A
    /// confirmed custom slot is one the chat cache's writer lists ([`Self::cache_channels`]).
    /// Returns the slot's number.
    pub(crate) fn confirm_slot(&mut self, name: &str) -> Option<u32> {
        let i = self.joined.iter().position(|c| {
            c.held().is_some_and(|c| {
                c.state != SlotState::Confirmed && c.name.eq_ignore_ascii_case(name)
            })
        })?;
        let slot = self.joined[i].held_mut()?;
        slot.state = SlotState::Confirmed;
        let (id, name) = (slot.id, slot.name.clone());
        let bit = zone_bit(id);
        match &mut self.zone_mask {
            Some(mask) => *mask |= bit,
            // No join precedes the cache loader, so this is a broken ordering.
            None if bit != 0 => log::warn!(
                "chat: {name:?} joined before the zone mask was seated — bit {bit:#x} dropped"
            ),
            None => {}
        }
        self.recompute_defense_channel();
        self.dirty = true;
        Some(i as u32 + 1)
    }

    /// `0x49bb20`'s store of the join notice's instance (`+0x98`) on slot `number`.
    pub(crate) fn store_instance(&mut self, number: u32, instance: u32) {
        if let Some(cell) = (number as usize)
            .checked_sub(1)
            .and_then(|i| self.instances.get_mut(i))
        {
            *cell = instance;
        }
    }

    /// `0x49bd50`: whether a slot with a number (`0x49bd72`) in state 0 (`0x49bd7c`) has a
    /// `+0x94` id naming a row (`0x49bd83`-`0x49bd96`) with both `ZONE_DEP` and `DEFENSE`
    /// (`0x49bd9b`, `0x49bda2`), which is row 22 alone; a custom channel's id 0 names no row.
    pub(crate) fn recompute_defense_channel(&mut self) {
        use benilla_formats::chat_channel_flags::{DEFENSE, ZONE_DEP};
        let joined = self
            .confirmed_slots()
            .filter_map(|(_, slot)| self.channels.row(slot.id))
            .any(|row| row.flags & (ZONE_DEP | DEFENSE) == ZONE_DEP | DEFENSE);
        self.defense_channel = joined;
    }

    /// The slot holding `name` (case-insensitive) in any state, the lookup `0x49be90`.
    fn slot(&self, name: &str) -> Option<&ChannelSlot> {
        self.number_of(name)
            .and_then(|n| self.joined[n as usize - 1].held())
    }

    /// The state of the slot holding `name`; `None` is the reference's no-record leg.
    pub(crate) fn slot_state(&self, name: &str) -> Option<SlotState> {
        self.slot(name).map(|s| s.state)
    }

    /// The slots as the lookups read them, holes kept so `/N` addresses the right channel, each
    /// with its id and whether it is in state 0, which the by-number lookups `0x49be50` and
    /// `0x49bf30` and the lists require.
    pub(crate) fn names(&self) -> Vec<Option<benilla_ui::script::JoinedChannel>> {
        self.joined
            .iter()
            .map(|s| {
                s.held().map(|s| benilla_ui::script::JoinedChannel {
                    name: s.name.clone(),
                    id: s.id,
                    confirmed: s.state == SlotState::Confirmed,
                })
            })
            .collect()
    }

    /// Push the slots into the VM's mirror, which the channel lookups read with no host to ask;
    /// with one lent they read the slot array itself, as the reference does
    /// ([`ChannelLive`]). Every step that writes a slot's name or state ends with this, so the
    /// mirror never lags the slot it copies.
    pub(crate) fn mirror_into(&self, script: &mut benilla_ui::script::UiScript) {
        script.set_joined_channels(self.names());
    }

    /// The slots in state 0 with their numbers, the set the lists (`0x4a01f2`, `0x4a0302`) and
    /// the defense broadcasts (`0x49dd5a`, `0x49deaa`) walk.
    pub(crate) fn confirmed_slots(&self) -> impl Iterator<Item = (u32, &ChannelSlot)> {
        self.joined
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i as u32 + 1, s.held()?)))
            .filter(|(_, s)| s.state == SlotState::Confirmed)
    }

    /// The 1-based number of `name` (case-insensitive), if joined.
    pub(crate) fn number_of(&self, name: &str) -> Option<u32> {
        self.joined
            .iter()
            .position(|c| c.held().is_some_and(|c| c.name.eq_ignore_ascii_case(name)))
            .map(|i| i as u32 + 1)
    }

    /// Whether any record, held or freed, carries row `id`: the walk's `0x49bef0`, which compares
    /// `+0x94` alone (`0x49bf10`).
    pub(crate) fn carries_row(&self, id: u32) -> bool {
        self.joined.iter().any(|r| r.id() == id)
    }

    /// The allocator `0x49b980`, run when a join is sent: a name already held keeps its slot as it
    /// is (`0x49b991`); otherwise the first freed record (`0x49b9b0`), whose id it overwrites
    /// (`0x49ba01`), else a new one under [`MAX_CHANNELS`], takes the name and row `id` in state 1
    /// (`0x49ba0f`, `0x49bb05`). With all ten taken it makes none (`0x49b9c0`), and the caller
    /// shows `ERR_TOO_MANY_CHAT_CHANNELS` (`0x199`, `0x49b9c5`) and sends the join anyway.
    pub(crate) fn claim_slot(&mut self, name: &str, id: u32) -> Option<u32> {
        if let Some(n) = self.number_of(name) {
            return Some(n);
        }
        // The slots are live again: the cache's list reads them.
        self.ended_custom = None;
        let slot = SlotRecord::Held(ChannelSlot::pending(name, id));
        if let Some(i) = self.joined.iter().position(|r| r.held().is_none()) {
            self.joined[i] = slot;
            return Some(i as u32 + 1);
        }
        if self.joined.len() >= MAX_CHANNELS {
            return None;
        }
        self.joined.push(slot);
        Some(self.joined.len() as u32)
    }

    /// Free the slot holding `name` in place (`0x49bbd0`), so no other channel renumbers; the
    /// record keeps its id. A freed custom slot has no number, so the chat cache's writer skips it
    /// (`0x499b90`).
    pub(crate) fn free_slot(&mut self, name: &str) -> Option<u32> {
        let n = self.number_of(name)?;
        let record = &mut self.joined[n as usize - 1];
        let id = record.id();
        *record = SlotRecord::Freed { id };
        self.recompute_defense_channel();
        self.dirty = true;
        Some(n)
    }

    /// The stamp of the record holding `name`, as the reference reads it off one record
    /// (`0x49b113`-`0x49b12a`: `+0x00` number, `+0x04` name, `+0x94` ChannelID, `+0x98` split
    /// index); `None` for an empty name or one no slot holds (`0x49aa86`, `0x49b12f`).
    pub(crate) fn stamp_of(&self, name: &str) -> Option<ChannelStamp> {
        let number = self.number_of(name).filter(|_| !name.is_empty())?;
        Some(ChannelStamp {
            number,
            id: self.joined[number as usize - 1].id(),
            instance: self.instances[number as usize - 1],
        })
    }

    /// Stamp an event's channel args from our slot ([`ChannelStamp::apply`]); a miss stamps
    /// nothing, as the four args are one record.
    pub(in crate::client::chat) fn stamp_channel(&self, event: &mut super::feed::ChatEvent) {
        if let Some(stamp) = self.stamp_of(&event.channel) {
            stamp.apply(event);
        }
    }
}

/// What a channel line's record stamps on it ([`ChannelState::stamp_of`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChannelStamp {
    number: u32,
    id: u32,
    instance: u32,
}

impl ChannelStamp {
    /// Stamp `event`, whose `channel` is the record's name: arg4 becomes `"N. Name"` (`0x8445c8`,
    /// the hit leg `0x49aa48`), arg8 the number, arg9 the name with its zone tail and arg7 the
    /// slot's id; arg10 is its instance.
    fn apply(self, event: &mut super::feed::ChatEvent) {
        event.channel_base = event.channel.clone();
        event.zone_channel_id = self.id;
        event.channel_number = self.number;
        event.instance = self.instance;
        event.channel = format!("{}. {}", self.number, event.channel_base);
    }
}

/// The name `row` composes to in `zone_name`, an area with `area_flags`: the pattern with the
/// city word for a city-named row (`0x20`) in a capital (`0x100`) when a city row exists, else
/// with the zone's name (`0x49a2d0`-`0x49a2f6`, `0x49a4af`-`0x49a4d8`, `0x49ecb6`-`0x49ece0`).
/// `None` when that word is empty, where the join and leave bodies send nothing for any row
/// (`0x49ece3`-`0x49ecea`, `0x49efca`-`0x49efd5`) and the walk does not run (`0x49a235`).
///
/// Deviation: in a capital with a blank city word the walk composes `"Trade - "` (it tests the
/// row pointer, not the string, `0x49a2e4`-`0x49a2ed`); we decline, because a wrong channel name
/// is joined silently and for good.
fn compose(
    row: &benilla_formats::ChatChannelRow,
    zone_name: &str,
    area_flags: u32,
    city_word: Option<&str>,
) -> Option<String> {
    let word = match city_word {
        Some(city) if row.takes_city_name() && area_flags & AREA_FLAG_CAPITAL != 0 => city,
        _ => zone_name,
    };
    (!word.is_empty()).then(|| row.joinable_name(word))
}

/// One step of a walk, in wire order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WalkStep {
    /// `CMSG_LEAVE_CHANNEL` of the old name (`0x49a367`), from a confirmed slot only (`0x49a35e`).
    Leave(String),
    /// `CMSG_JOIN_CHANNEL` (`0x49a3e1` in pass 1, `0x49a536` in pass 2, `0x49a5e2` in pass 3).
    Join(String),
    /// `0x49bc50`: renamed in place at send time ([`ChannelState::rename_slot`]).
    Rename { old: String, new: String },
    /// `0x49b980`: a slot claimed with its ChannelID, before the city gate (`0x49a50d`), or with
    /// id 0 for a deferred join (`0x49a5da`).
    Register { name: String, id: u32 },
    /// `0x49bcf0`: state 3, the row stopped applying; the record and its number survive.
    Suspend(String),
}

/// The walk: `ZoneChannelRefresh 0x49a210`'s three passes, for a player in `zone_name`, an area
/// with `area_flags`, each step written to the slots as it is taken, so a row reads the table as
/// the steps before it left it: General's register can reuse a freed record and overwrite its id
/// (`0x49b9b0`, `0x49ba01`), which LocalDefense's by-id lookup then no longer finds. Nothing at all
/// with no zone text (`0x49a235`, `0x49a23d`). The steps come back in wire order.
///
/// - Pass 1 (`0x49a284`) takes each slot with a number and a ChannelID naming a row
///   (`0x49a295`-`0x49a2ca`), in slot order, and composes its name for this zone whatever the mask
///   says. An unchanged name is left alone unless the slot is suspended (`0x49a31c`, `0x49a337`).
///   Otherwise a confirmed slot leaves (`0x49a35e`), then a city-only row (`0x10`) in an area
///   without `0x8` suspends (`0x49a3b8`-`0x49a3cb`, a no-op on a suspended slot) and any other is
///   renamed and re-joined (`0x49a3dc`-`0x49a410`).
/// - Pass 2 (`0x49a468`) takes each row whose mask bit is set (`0x49a494`), that no record
///   carries by id, a freed one included (`0x49bef0`, `0x49a4a2`), and whose composed name no slot
///   holds (`0x49be90`), in DBC order: it registers the slot (`0x49a50d`), then suspends it or
///   joins by the same city gate (`0x49a512`-`0x49a577`).
/// - Pass 3 (`0x49a5b4`) registers and joins each deferred name with id 0 (`0x49a5da`, `0x49a5e2`).
///
/// A registration with all ten slots taken shows its error and the join still goes out
/// (`0x49a50d`, `0x49a5da` → `0x49b9c5`).
pub(crate) fn run_walk(
    channels: &mut ChannelState,
    zone_name: &str,
    area_flags: u32,
    city_word: Option<&str>,
    full: &mut bool,
) -> Vec<WalkStep> {
    use WalkStep as W;
    if zone_name.is_empty() {
        return Vec::new();
    }
    let in_city = area_flags & AREA_FLAG_TRADE_CHANNEL != 0;
    let eligible = |row: &benilla_formats::ChatChannelRow| in_city || !row.is_city_only();
    let mut steps = Vec::new();
    let mut take = |channels: &mut ChannelState, step: WalkStep| {
        write_slot(&step, channels, full);
        steps.push(step);
    };

    // Pass 1.
    for i in 0..channels.joined.len() {
        let Some(slot) = channels.joined[i].held().cloned() else {
            continue;
        };
        let Some(row) = channels.channels.row(slot.id).cloned() else {
            continue; // a custom channel: not the walk's
        };
        let old = slot.name;
        let Some(new) = compose(&row, zone_name, area_flags, city_word) else {
            continue; // the deviation in `compose`: no name to join
        };
        if slot.state != SlotState::Suspended && new.eq_ignore_ascii_case(&old) {
            continue;
        }
        if slot.state == SlotState::Confirmed {
            take(channels, W::Leave(old.clone()));
        }
        if eligible(&row) {
            take(
                channels,
                W::Rename {
                    old,
                    new: new.clone(),
                },
            );
            take(channels, W::Join(new));
        } else if slot.state != SlotState::Suspended {
            take(channels, W::Suspend(old));
        }
    }

    // Pass 2.
    for i in 0..channels.channels.rows().len() {
        let row = channels.channels.rows()[i].clone();
        if !channels.zone_row_wanted(row.id) || channels.carries_row(row.id) {
            continue;
        }
        let Some(name) = compose(&row, zone_name, area_flags, city_word) else {
            continue;
        };
        if channels.number_of(&name).is_some() {
            continue;
        }
        take(
            channels,
            W::Register {
                name: name.clone(),
                id: row.id,
            },
        );
        if eligible(&row) {
            take(channels, W::Join(name));
        } else {
            take(channels, W::Suspend(name));
        }
    }

    // Pass 3.
    for name in channels.deferred_joins.clone() {
        take(
            channels,
            W::Register {
                name: name.clone(),
                id: 0,
            },
        );
        take(channels, W::Join(name));
    }
    steps
}

/// One step's slot write: the rename `0x49bc50`, the allocator `0x49b980`, the suspend `0x49bcf0`.
fn write_slot(step: &WalkStep, channels: &mut ChannelState, full: &mut bool) {
    match step {
        WalkStep::Leave(_) | WalkStep::Join(_) => {}
        WalkStep::Rename { old, new } => {
            channels.rename_slot(old, new);
        }
        WalkStep::Register { name, id } => {
            *full |= channels.claim_slot(name, *id).is_none();
        }
        WalkStep::Suspend(name) => {
            channels.suspend_slot(name);
        }
    }
}

pub(crate) fn zone_channel_catalog(
    catalog: &ChatChannelsCatalog,
    zone_name: &str,
    area_flags: u32,
    city_word: Option<&str>,
) -> Vec<benilla_ui::script::ZoneChannelRow> {
    let in_city = area_flags & AREA_FLAG_TRADE_CHANNEL != 0;
    catalog
        .rows()
        .iter()
        .map(|r| benilla_ui::script::ZoneChannelRow {
            id: r.id,
            shortcut: r.shortcut.clone(),
            resolved: compose(r, zone_name, area_flags, city_word),
            listed: !r.is_city_only() || in_city,
            guild_recruitment: r.is_guild_recruitment(),
        })
        .collect()
}
/// The packet of an admin verb, its channel argument resolved by `key`; `None` when it resolves
/// to nothing.
pub(super) fn admin_command(
    cmd: ChannelCommand,
    key: impl Fn(&str) -> Option<String>,
) -> Option<ClientCommand> {
    use ChannelCommand as C;
    use ClientCommand as W;
    Some(match cmd {
        C::List { name } => W::ChannelList { name: key(&name)? },
        C::DisplayOwner { name } => W::ChannelOwner { name: key(&name)? },
        C::Moderate { name } => W::ChannelModerate { name: key(&name)? },
        C::ToggleAnnouncements { name } => W::ChannelAnnouncements { name: key(&name)? },
        C::SetOwner { name, player } => W::ChannelSetOwner {
            name: key(&name)?,
            player,
        },
        C::SetPassword { name, password } => W::ChannelPassword {
            name: key(&name)?,
            password,
        },
        C::Ban { name, player } => W::ChannelBan {
            name: key(&name)?,
            player,
        },
        C::Invite { name, player } => W::ChannelInvite {
            name: key(&name)?,
            player,
        },
        C::Kick { name, player } => W::ChannelKick {
            name: key(&name)?,
            player,
        },
        C::Moderator { name, player } => W::ChannelModerator {
            name: key(&name)?,
            player,
        },
        C::Unmoderator { name, player } => W::ChannelUnmoderator {
            name: key(&name)?,
            player,
        },
        C::Mute { name, player } => W::ChannelMute {
            name: key(&name)?,
            player,
        },
        C::Unmute { name, player } => W::ChannelUnmute {
            name: key(&name)?,
            player,
        },
        C::Unban { name, player } => W::ChannelUnban {
            name: key(&name)?,
            player,
        },
        C::Join { .. } | C::Leave { .. } | C::ListAll => return None,
    })
}
