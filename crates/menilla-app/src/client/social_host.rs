//! Native friend/ignore lists and Who records from pinned Benilla ui_social.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{ClientCatalogs, ClientHost, NativeSession, SharedState};
use benilla_formats::{ChrClasses, ChrRaces};
use benilla_protocol::{
    messages::{friend_result, friend_status, FriendEntry, FriendStatusUpdate},
    SessionEvent,
};
use benilla_ui::script::UiScript;
use menilla_session::ClientCommand;

mod commands;
mod feed;
mod live;
mod query;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
struct Tables<'a> {
    races: Option<&'a ChrRaces>,
    classes: Option<&'a ChrClasses>,
}
impl<'a> From<&'a ClientCatalogs> for Tables<'a> {
    fn from(catalogs: &'a ClientCatalogs) -> Self {
        Self {
            races: catalogs.races.as_ref(),
            classes: Some(&catalogs.classes),
        }
    }
}
impl<'a> Tables<'a> {
    fn race(self, race: u8) -> Option<&'a str> {
        self.races?.names(u32::from(race)).map(|(name, _)| name)
    }
    fn class(self, class: u8) -> Option<&'a str> {
        let rows = self.classes?;
        let id = u32::from(class);
        rows.has_row(id).then(|| rows.name(id).unwrap_or_default())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChatLine {
    key: &'static str,
    name: Option<String>,
}
impl ChatLine {
    fn key(key: &'static str) -> Self {
        Self { key, name: None }
    }

    fn show(self, script: &mut UiScript, shared: &std::cell::RefCell<SharedState>) {
        let mut text = script.global_text(self.key);
        if let Some(name) = self.name {
            let args = [benilla_ui::strings::Arg::S(&name); 2];
            text = benilla_ui::strings::fill(&text, &args[..name_pushes(self.key)]);
        }
        if !text.is_empty() {
            super::chat::system_line(script, shared, text);
        }
    }
}

/// The friend slots (`0x32`).
const FRIEND_SLOTS: usize = 50;
/// The ignore slots (`0x19`), 8 bytes each from `+0x650`.
const IGNORE_SLOTS: usize = 25;
/// The `/who` array's slots (`0xc281b8`, stride `0xa0`; the cap at `0x5adf87`).
const WHO_SLOTS: usize = 50;

/// The name cache (`0xc0e228`) as the list's functions reach it, through `0x55f080`.
trait Names {
    /// The lookup with a callback: the cached name, or `None` after asking the server.
    fn lookup(&self, guid: u64) -> Option<String>;
    /// The lookup with none: the cached name, never asking.
    fn read(&self, guid: u64) -> Option<String>;
}

/// The two lists as a step left them: the social lane seats them around the step's listeners
/// ([`SocialState::swap_lists`]), so the getters and the index verbs read the list the step's
/// signal left, as the reference's run inside the handler (`0x5ae867`, `0x5ae92d`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lists {
    slots: Vec<FriendSlot>,
    friends_pending: u32,
    ignores: Vec<u64>,
    ignores_pending: u32,
}

/// One thing a handler did that Lua hears, with the lists as it left them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Step {
    heard: Heard,
    lists: Lists,
}

/// Which list a signal is about: `FRIENDLIST_UPDATE` (`0x15f`, `0x5ae867`) or
/// `IGNORELIST_UPDATE` (`0x160`, `0x5ae92d`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListEvent {
    Friends,
    Ignores,
}

/// What a handler did that Lua hears, in the order it did it: a list event signalled, a line
/// shown (`0x496720`), or an `SMSG_WHO` answer routed.
#[derive(Clone, Debug, PartialEq)]
enum Heard {
    Event(ListEvent),
    Line(ChatLine),
    /// The raw count (the first dword), which picks the exit (`0x5adfca`) and fills the count
    /// line (`0x5ae0f1`), and every record in wire order, resolved, which the chat exit prints as
    /// it reads them (`0x5ae0a1`).
    Who {
        raw: u32,
        wire: Vec<benilla_ui::script::WhoInfo>,
    },
    /// `MSG_LOOKING_FOR_GROUP`'s reply (`0x4e8dc0`), which the VM writes over its list.
    Lfg(benilla_ui::script::LfgReply),
}

/// One friend slot, the 32 bytes at `+0x20·k`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FriendSlot {
    /// `+0`, written 0 or 1 only.
    online: bool,
    /// `+1`, the status flags: 2 away, 4 busy.
    status: u8,
    /// `+4`, the slot's own copy of the name, null until a lookup finds one.
    name: Option<String>,
    /// `+8`; 0 is an empty slot.
    guid: u64,
    /// `+0x10`, `+0x14`, `+0x18`.
    level: u32,
    class: u32,
    area: u32,
}

/// A name lookup that missed, waiting for the cache's callback: the friends' `0x5ace70` or the
/// ignores' `0x5acf40`, with the message the lookup passed, `None` for `0x1d1`, which only stores
/// the name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct NameWait {
    guid: u64,
    line: Option<&'static str>,
    ignore: bool,
}

/// The social session: filled by the social handlers and the calls, read by the getters through
/// the call host , cleared at the world's teardown.
pub(crate) struct SocialState {
    slots: Vec<FriendSlot>,
    /// `+0x640`, the friend names pending; never reset, so a lookup no answer reaches holds every
    /// later sort.
    friends_pending: u32,
    /// The selected friend's guid (`+0x648`); 0 is none.
    selected_friend: u64,
    /// The 25 ignore guids (`+0x650`); 0 is an empty slot.
    ignores: Vec<u64>,
    /// `+0x718`, the ignore names pending, as `+0x640` for the friends.
    ignores_pending: u32,
    /// The selected ignore's guid (`+0x720`); 0 is none.
    selected_ignore: u64,
    /// The `/who` array (`0xc281b8`): 50 records, the first `who_count` in the chain's order. A
    /// static the list never frees, so a slot past the count keeps what an earlier answer left.
    pub(super) who_slots: Vec<benilla_protocol::messages::WhoEntry>,
    /// The kept count (`0xc2a120`), the raw count capped at 50, and the server's total
    /// (`0xc2a124`).
    pub(super) who_count: u32,
    pub(super) who_total: u32,
    /// The `/who` sort chain (`SortWho`'s seven `{key, dir}` slots at `0xc2817c`).
    who_sort: benilla_ui::script::WhoSortChain,
    /// The lookups that missed, in the order made.
    waits: Vec<NameWait>,
    /// What the running handler raised, in order, each with the lists it left, which it stamps
    /// onto the social lane as it returns .
    heard: Vec<Step>,
}

impl Default for SocialState {
    fn default() -> Self {
        Self {
            slots: vec![FriendSlot::default(); FRIEND_SLOTS],
            friends_pending: 0,
            selected_friend: 0,
            ignores: vec![0; IGNORE_SLOTS],
            ignores_pending: 0,
            selected_ignore: 0,
            who_slots: vec![Default::default(); WHO_SLOTS],
            who_count: 0,
            who_total: 0,
            who_sort: Default::default(),
            waits: Vec::new(),
            heard: Vec::new(),
        }
    }
}

impl SocialState {
    /// Drop the session's state, as the teardown frees the list (`0x5ae2d0`) and the next world
    /// entry builds an empty one (`0x5adc50`, from `0x401666`), seeding the `/who` sort chain and
    /// zeroing the `/who` counts with it (`0x5add04`-`0x5add1e`, only while the list `0xc28168` is
    /// null). The `/who` array is a static nothing clears, so its records stay.
    pub(crate) fn clear_session(&mut self) {
        *self = Self {
            who_slots: std::mem::take(&mut self.who_slots),
            ..Self::default()
        };
    }

    /// Is `guid` in an ignore slot? The reference's `IsIgnored` (`0x5ae5a0`): an ignored player's
    /// chat and text emotes drop silently (`0x49dc36`), and their duel is declined (`0x4d4a33`).
    pub(crate) fn is_ignored(&self, guid: u64) -> bool {
        guid != 0 && self.ignores.contains(&guid)
    }

    pub(super) fn is_friend(&self, guid: u64) -> bool {
        self.find(guid).is_some()
    }

    /// Signal `event` with the lists as they stand, for the lane to fire in order.
    fn signal(&mut self, event: ListEvent) {
        self.step(Heard::Event(event));
    }

    /// Show `line` with the lists as they stand, for the lane to show in order.
    fn line(&mut self, line: ChatLine) {
        self.step(Heard::Line(line));
    }

    fn step(&mut self, heard: Heard) {
        let lists = Lists {
            slots: self.slots.clone(),
            friends_pending: self.friends_pending,
            ignores: self.ignores.clone(),
            ignores_pending: self.ignores_pending,
        };
        self.heard.push(Step { heard, lists });
    }

    /// Trade the lists for `lists`: the lane swaps a step's lists in around its listeners, so the
    /// getters read, and the verbs they call act on, the list their signal left (`FriendsFrame.lua`'s
    /// `FriendsList_Update` selects friend 1 inside the event, `0x5ae4d0`), and swaps them back
    /// after. No verb writes the lists.
    fn swap_lists(&mut self, lists: &mut Lists) {
        std::mem::swap(&mut self.slots, &mut lists.slots);
        std::mem::swap(&mut self.friends_pending, &mut lists.friends_pending);
        std::mem::swap(&mut self.ignores, &mut lists.ignores);
        std::mem::swap(&mut self.ignores_pending, &mut lists.ignores_pending);
    }

    /// Is `guid` in a friend slot? The reference's `IsFriend` (`0x5ae810`), which keeps the guild
    /// sign-on line from announcing a friend twice; it compares all 50 slots.
    /// The first of the 50 slots holding `guid`, empty ones included, so guid 0 finds the first
    /// empty slot (`0x5acc20`, `0x5aead1`, `0x5aeb41`).
    fn find(&self, guid: u64) -> Option<usize> {
        self.slots.iter().position(|s| s.guid == guid)
    }

    /// `FindOrAddFriendSlot` (`0x5aea60`): the slot holding `guid`, else the first empty one, which
    /// takes the guid and an online byte of 0; the scan stops at that empty slot. A full list
    /// without the guid writes it before the object in the reference (`0x5aea92`) and finds none.
    fn find_or_add(&mut self, guid: u64) -> Option<usize> {
        for (k, slot) in self.slots.iter_mut().enumerate() {
            if slot.guid == guid {
                return Some(k);
            }
            if slot.guid == 0 {
                slot.guid = guid;
                slot.online = false;
                return Some(k);
            }
        }
        None
    }

    /// `SetFriendStatus` (`0x5aeb30`): the online byte of the slot holding `guid`.
    fn set_online(&mut self, guid: u64, online: bool) {
        if let Some(k) = self.find(guid) {
            self.slots[k].online = online;
        }
    }

    /// `SetFriendName` (`0x5aeac0`): the name of the slot holding `guid`.
    fn set_name(&mut self, guid: u64, name: &str) {
        if let Some(k) = self.find(guid) {
            self.slots[k].name = Some(name.to_string());
        }
    }

    /// `SortFriends` (`0x5ae850`): the CRT `qsort` of the 50 slots with `CompareFriends`
    /// (`0x5ae870`), then `FRIENDLIST_UPDATE` (`0x5ae867`).
    fn sort_friends(&mut self) {
        benilla_ui::crt::qsort(&mut self.slots, compare_friends);
        self.signal(ListEvent::Friends);
    }

    /// `SortIgnores` (`0x5ae910`): the CRT `qsort` of the 25 guids with `CompareIgnoredByName`
    /// (`0x5ae940`), then `IGNORELIST_UPDATE` (`0x5ae92d`).
    fn sort_ignores(&mut self, names: &dyn Names) {
        benilla_ui::crt::qsort(&mut self.ignores, |&a, &b| compare_ignores(a, b, names));
        self.signal(ListEvent::Ignores);
    }

    /// `DecrementPendingFriendNames` (`0x5aeb70`) and `DecrementPendingIgnoreNames` (`0x5aeb90`):
    /// a pending count above 0 drops by one, and its list sorts when it reaches 0.
    fn decrement_pending(&mut self, ignore: bool, names: &dyn Names) {
        let pending = if ignore {
            &mut self.ignores_pending
        } else {
            &mut self.friends_pending
        };
        if *pending == 0 {
            return;
        }
        *pending -= 1;
        if *pending == 0 {
            if ignore {
                self.sort_ignores(names);
            } else {
                self.sort_friends();
            }
        }
    }

    /// Look `guid`'s name up with a list's callback, the miss counted in that list's pending count
    /// and its callback waited for.
    fn look_up(
        &mut self,
        guid: u64,
        line: Option<&'static str>,
        ignore: bool,
        names: &dyn Names,
    ) -> Option<String> {
        let name = names.lookup(guid);
        if name.is_none() {
            let pending = if ignore {
                &mut self.ignores_pending
            } else {
                &mut self.friends_pending
            };
            *pending = pending.wrapping_add(1);
            self.waits.push(NameWait { guid, line, ignore });
        }
        name
    }

    /// `AddIgnoreSlot` (`0x5af5d0`): `guid` into the first empty slot, with no test for a slot
    /// holding it already, or dropped when all 25 are taken (`0x5af5eb`, `0x5af5f0`). With
    /// `look` its name is looked up (`0x5af627`) and the ignores sort with nothing pending
    /// (`0x5af636`).
    fn add_ignore_slot(&mut self, guid: u64, look: bool, names: &dyn Names) {
        let Some(k) = self.ignores.iter().position(|&g| g == 0) else {
            return;
        };
        self.ignores[k] = guid;
        if !look {
            return;
        }
        self.look_up(guid, None, true, names);
        if self.ignores_pending == 0 {
            self.sort_ignores(names);
        }
    }

    /// `0x5af650`, result 16's: the first slot holding `guid` zeroed, and the ignores sorted when
    /// nothing is pending (`0x5af691`); the selection stays.
    fn remove_ignore(&mut self, guid: u64, names: &dyn Names) {
        if let Some(k) = self.ignores.iter().position(|&g| g == guid) {
            self.ignores[k] = 0;
            if self.ignores_pending == 0 {
                self.sort_ignores(names);
            }
        }
    }

    /// `SMSG_FRIEND_LIST` (`0x5ae350`): every slot's name freed (`0x5ae366`-`0x5ae388`), then up to
    /// 50 records into the slots from the first, a status of 0 storing zeros for the area, level
    /// and class (`0x5ae415`); the slots past the records keep their guids. Each name is copied
    /// from the cache (`0x5ae438`-`0x5ae451`) or counted pending (`0x5ae459`), and the list sorts
    /// only with nothing pending (`0x5ae475`-`0x5ae481`).
    fn apply_friend_list(&mut self, friends: &[FriendEntry], names: &dyn Names) {
        for slot in &mut self.slots {
            slot.name = None;
        }
        for (k, entry) in friends.iter().take(FRIEND_SLOTS).enumerate() {
            let on = entry.status != friend_status::OFFLINE;
            self.slots[k] = FriendSlot {
                online: on,
                status: entry.status,
                name: None,
                guid: entry.guid,
                level: if on { entry.level } else { 0 },
                class: if on { entry.class } else { 0 },
                area: if on { entry.area } else { 0 },
            };
            let name = self.look_up(entry.guid, None, false, names);
            self.slots[k].name = name;
        }
        if self.friends_pending == 0 {
            self.sort_friends();
        }
    }

    /// `SMSG_IGNORE_LIST` (`0x5af530`): the 25 slots zeroed (`0x5af548`), then every guid the
    /// count names, with no cap: each seated by `AddIgnoreSlot` without a lookup (`0x5af578`), which
    /// drops one past the 25th, then looked up with the ignores' callback (`0x5af59a`), a miss
    /// counted (`0x5af5a3`). The ignores sort only with nothing pending (`0x5af5b2`).
    fn apply_ignore_list(&mut self, guids: &[u64], names: &dyn Names) {
        self.ignores = vec![0; IGNORE_SLOTS];
        for &guid in guids {
            self.add_ignore_slot(guid, false, names);
            self.look_up(guid, None, true, names);
        }
        if self.ignores_pending == 0 {
            self.sort_ignores(names);
        }
    }

    /// `SMSG_FRIEND_STATUS`, `HandleResult` (`0x5acab0`) through its table (`0x5ace1c`): a result
    /// that names no one shows its line alone; the others act on a list, then look the name up
    /// with their line as the callback's message. A cached name is stored for an add
    /// (`0x5acdbd`), the list sorts and the line shows with the name (`0x5acdd5`-`0x5ace08`); a
    /// miss counts as pending and returns unsignalled (`0x5acba6`-`0x5acdba`).
    fn apply_friend_status(&mut self, update: FriendStatusUpdate, names: &dyn Names) {
        let FriendStatusUpdate {
            result,
            guid,
            online,
        } = update;
        let key = result_key(result);
        let fill = |slot: &mut FriendSlot| {
            // The tail's status byte and three dwords (`0x5acb04`-`0x5acb33`); a packet without
            // one reads zeros here, where the reference reads stale stack.
            let tail = online.unwrap_or(benilla_protocol::messages::FriendOnline {
                status: 0,
                area: 0,
                level: 0,
                class: 0,
            });
            slot.status = tail.status;
            slot.area = tail.area;
            slot.level = tail.level;
            slot.class = tail.class;
        };
        let ignore = match result {
            friend_result::ONLINE => {
                if let Some(k) = self.find(guid) {
                    fill(&mut self.slots[k]);
                }
                self.set_online(guid, true);
                false
            }
            friend_result::OFFLINE => {
                self.set_online(guid, false);
                false
            }
            // `ClearFriendSlot` (`0x5aea00`): the guid and the name; the rest of the slot stays.
            friend_result::REMOVED => {
                if let Some(k) = self.find(guid) {
                    self.slots[k].guid = 0;
                    self.slots[k].name = None;
                }
                false
            }
            friend_result::ADDED_ONLINE => {
                if let Some(k) = self.find_or_add(guid) {
                    fill(&mut self.slots[k]);
                }
                self.set_online(guid, true);
                false
            }
            friend_result::ADDED_OFFLINE => {
                self.find_or_add(guid);
                self.set_online(guid, false);
                false
            }
            friend_result::ALREADY => {
                self.find_or_add(guid);
                false
            }
            friend_result::IGNORE_ALREADY => true,
            friend_result::IGNORE_ADDED => {
                self.add_ignore_slot(guid, true, names);
                true
            }
            friend_result::IGNORE_REMOVED => {
                self.remove_ignore(guid, names);
                true
            }
            // Every other result shows its line alone.
            _ => return self.line(ChatLine::key(key)),
        };
        let Some(name) = self.look_up(guid, Some(key), ignore, names) else {
            return;
        };
        if key == "ERR_FRIEND_ADDED_S" {
            self.set_name(guid, &name);
        }
        // The cached arm sorts the list the result acted on, pending or not, then shows the line
        // (`0x5acdde` → `0x5acde6`, `0x5ace00` → `0x5ace08`).
        if ignore {
            self.sort_ignores(names);
        } else {
            self.sort_friends();
        }
        self.line(named_line(key, &name));
    }

    /// The name cache's answer for `guid`, `found` or refused: each lookup that missed it runs its
    /// callback in the order made. The friends' (`0x5ace70`) stores a found name (`0x5acf0a`),
    /// drops the pending count (`0x5acf15`) and shows its line with the name (`0x5acf27`); for a
    /// refusal it shows `ERR_FRIEND_ERROR` (`0x5ace9f`), drops the count (`0x5aceb6`) and sends
    /// `CMSG_DEL_FRIEND` (`0x5acec8`). Neither line shows for the list's lookups (`0x1d1`). The
    /// ignores' (`0x5acf40`) drops its count and shows its line for a found name (`0x5acf97`,
    /// `0x5acfe2`); for a refusal it shows `ERR_FRIEND_ERROR` (`0x5acf6e`), sends
    /// `CMSG_DEL_IGNORE` (`0x5acf8c`) and drops its count (`0x5acf97`).
    fn apply_player_name(
        &mut self,
        guid: u64,
        found: Option<&str>,
        names: &dyn Names,
        send: &mut dyn FnMut(ClientCommand),
    ) {
        let (answered, waiting): (Vec<NameWait>, Vec<NameWait>) = std::mem::take(&mut self.waits)
            .into_iter()
            .partition(|w| w.guid == guid);
        self.waits = waiting;
        for wait in answered {
            match found {
                Some(name) => {
                    if !wait.ignore {
                        self.set_name(guid, name);
                    }
                    self.decrement_pending(wait.ignore, names);
                    if let Some(key) = wait.line {
                        self.line(named_line(key, name));
                    }
                }
                None => {
                    if wait.line.is_some() {
                        self.line(ChatLine::key("ERR_FRIEND_ERROR"));
                    }
                    if wait.ignore {
                        send(ClientCommand::DelIgnore { guid });
                        self.decrement_pending(true, names);
                    } else {
                        self.decrement_pending(false, names);
                        send(ClientCommand::DelFriend { guid });
                    }
                }
            }
        }
    }

    /// `GetSelectedFriendIndex` (`0x5ae510`) plus one, as `GetSelectedFriend` answers it
    /// (`0x5ad272`): the slot holding the selected guid, 0 for none.
    fn selected_friend_index(&self) -> u32 {
        row_of(self.slots.iter().map(|s| s.guid), self.selected_friend)
    }

    /// `GetSelectedIgnore` (`0x5ae630` plus one): the slot holding the selected guid, 0 for none.
    fn selected_ignore_index(&self) -> u32 {
        row_of(self.ignores.iter().copied(), self.selected_ignore)
    }

    /// `SMSG_WHO` (`0x5adf60`): the kept count is the raw count capped at 50 (`0x5adf87`), the
    /// first 50 records are stored over the array's first slots (`0x5ae045`), the kept ones are
    /// sorted by the chain (`0x5ae0e2`), and the answer is routed to its exit (`0x5adfca`).
    fn apply_who(
        &mut self,
        results: benilla_protocol::messages::WhoResults,
        areas: Option<&benilla_formats::AreaTableCatalog>,
        names: Tables<'_>,
    ) {
        self.who_count = results.displayed.min(WHO_SLOTS as u32);
        self.who_total = results.total;
        for (slot, entry) in self.who_slots.iter_mut().zip(&results.entries) {
            *slot = entry.clone();
        }
        self.sort_who(areas, names);
        let wire = results
            .entries
            .iter()
            .map(|e| feed::who_row(e, areas, names))
            .collect();
        self.step(Heard::Who {
            raw: results.displayed,
            wire,
        });
    }

    /// `MSG_LOOKING_FOR_GROUP`'s reply (`0x4e8dc0`): the records, each class read resolved through
    /// `ChrClasses` as `GetLFGResults` does (`0x4e9952`-`0x4e9975`, empty for an id with no row),
    /// stored and signalled in the lane.
    fn apply_lfg(&mut self, results: benilla_protocol::messages::LfgResults, names: Tables<'_>) {
        let records = results
            .entries
            .into_iter()
            .map(|e| benilla_ui::script::LfgResultRead {
                name: e.name,
                level: e.level,
                class: e.class.map(|class| {
                    u8::try_from(class)
                        .ok()
                        .and_then(|c| names.class(c))
                        .map(str::to_owned)
                        .unwrap_or_default()
                }),
                slots: e.slots,
                comment: e.comment,
            })
            .collect();
        self.step(Heard::Lfg(benilla_ui::script::LfgReply {
            count: results.count,
            total: results.total,
            records,
        }));
    }

    /// The `qsort` of the kept records with the chain's comparator `0x5ada00`, at an answer
    /// (`0x5ae0e2`) and at a `SortWho` click (`0x5ad9d6`); the comparator compares the resolved
    /// names.
    fn sort_who(&mut self, areas: Option<&benilla_formats::AreaTableCatalog>, names: Tables<'_>) {
        let kept = &mut self.who_slots[..self.who_count as usize];
        let mut rows: Vec<_> = kept
            .iter()
            .map(|e| (feed::who_row(e, areas, names), e.clone()))
            .collect();
        rows.sort_by(|a, b| self.who_sort.compare(&a.0, &b.0));
        for (slot, (_, entry)) in kept.iter_mut().zip(rows) {
            *slot = entry;
        }
    }
}

/// `CompareFriends` (`0x5ae870`): an empty slot after a full one (`0x5ae876`-`0x5ae8b2`), an
/// offline slot after an online one (`0x5ae8b5`, `0x5ae8f4`), then the names by `SStrCmpI` with
/// no bound (`0x5ae8ce`), a missing name after a present one.
fn compare_friends(a: &FriendSlot, b: &FriendSlot) -> i32 {
    match (a.guid == 0, b.guid == 0) {
        (true, true) => return 0,
        (true, false) => return 1,
        (false, true) => return -1,
        (false, false) => {}
    }
    if a.online != b.online {
        return if a.online { -1 } else { 1 };
    }
    match (&a.name, &b.name) {
        (Some(x), Some(y)) => benilla_ui::crt::str_cmp_i(x, y),
        (None, None) => 0,
        (None, Some(_)) => 1,
        (Some(_), None) => -1,
    }
}

/// The 1-based slot holding the selected `guid`, 0 for none (`0x5ae510`, `0x5ae630`, plus one).
pub(super) fn row_of(slots: impl IntoIterator<Item = u64>, guid: u64) -> u32 {
    if guid == 0 {
        return 0;
    }
    slots
        .into_iter()
        .position(|g| g == guid)
        .map_or(0, |k| k as u32 + 1)
}

/// `CompareIgnoredByName` (`0x5ae940`): an empty slot after a full one (`0x5ae96f`, `0x5ae975`),
/// then the names the cache holds, read with no callback (`0x5ae98d`, `0x5ae9ab`), by `SStrCmpI`
/// with no bound (`0x5ae9c2`), a missing name after a present one.
fn compare_ignores(a: u64, b: u64, names: &dyn Names) -> i32 {
    match (a == 0, b == 0) {
        (true, true) => return 0,
        (true, false) => return 1,
        (false, true) => return -1,
        (false, false) => {}
    }
    match (names.read(a), names.read(b)) {
        (Some(x), Some(y)) => benilla_ui::crt::str_cmp_i(&x, &y),
        (None, None) => 0,
        (None, Some(_)) => 1,
        (Some(_), None) => -1,
    }
}

/// A result's line with the subject's name, which `DisplayError` is passed twice (`0x5acde3`); the
/// key's arity takes what it fills.
fn named_line(key: &'static str, name: &str) -> ChatLine {
    ChatLine {
        key,
        name: Some(name.to_owned()),
    }
}

/// The `GlobalStrings.lua` key each result shows, the catalog id its arm passes `DisplayError`
/// through the table at `0x5ace1c`: results 0 and 4 share `0x108`, 6 and 7 share `0x105`, and
/// every result past 17 shows `0x10b` (`0x5acab9` → `0x5acd85`). No result shows `0x103`,
/// `ERR_FRIEND_DB_ERROR`.
fn result_key(result: u8) -> &'static str {
    match result {
        friend_result::DB_ERROR | friend_result::NOT_FOUND => "ERR_FRIEND_NOT_FOUND",
        friend_result::LIST_FULL => "ERR_FRIEND_LIST_FULL",
        friend_result::ONLINE => "ERR_FRIEND_ONLINE_SS",
        friend_result::OFFLINE => "ERR_FRIEND_OFFLINE_S",
        friend_result::REMOVED => "ERR_FRIEND_REMOVED_S",
        friend_result::ADDED_ONLINE | friend_result::ADDED_OFFLINE => "ERR_FRIEND_ADDED_S",
        friend_result::ALREADY => "ERR_FRIEND_ALREADY_S",
        friend_result::SELF => "ERR_FRIEND_SELF",
        friend_result::ENEMY => "ERR_FRIEND_WRONG_FACTION",
        friend_result::IGNORE_FULL => "ERR_IGNORE_FULL",
        friend_result::IGNORE_SELF => "ERR_IGNORE_SELF",
        friend_result::IGNORE_NOT_FOUND => "ERR_IGNORE_NOT_FOUND",
        friend_result::IGNORE_ALREADY => "ERR_IGNORE_ALREADY_S",
        friend_result::IGNORE_ADDED => "ERR_IGNORE_ADDED_S",
        friend_result::IGNORE_REMOVED => "ERR_IGNORE_REMOVED_S",
        friend_result::IGNORE_AMBIGUOUS => "ERR_IGNORE_AMBIGUOUS",
        _ => "ERR_FRIEND_ERROR",
    }
}

/// How many times the subject's name fills a result's message, as the key's suffix names it: none
/// for a bare key, one for `_S`, two for `_SS` (the `|Hplayer:%s|h[%s]|h` link). Read off the key,
/// not the text, so a string not yet resolved never passes for one that takes no name.
fn name_pushes(key: &str) -> usize {
    if key.ends_with("_SS") {
        2
    } else if key.ends_with("_S") {
        1
    } else {
        0
    }
}

/// The single list used by both Lua and local chat, mail and trade filtering.
impl SharedState {
    pub(super) fn is_ignored_player(&self, guid: u64) -> bool {
        self.social.is_ignored(guid)
    }
}

impl NativeSession {
    /// Name answers have been filed before this packet-place step.
    pub(super) fn observe_social_event(&mut self, event: &SessionEvent) -> bool {
        let mut shared = self.shared.borrow_mut();
        let SharedState {
            social,
            names,
            commands,
            ..
        } = &mut *shared;
        let cache = CacheNames { names, commands };
        let catalogs = &*self.catalogs;
        match event {
            SessionEvent::FriendList { friends } => social.apply_friend_list(friends, &cache),
            SessionEvent::IgnoreList { guids } => social.apply_ignore_list(guids, &cache),
            SessionEvent::FriendStatus(update) => social.apply_friend_status(*update, &cache),
            SessionEvent::WhoResults(results) => {
                social.apply_who(results.clone(), Some(&catalogs.areas), catalogs.into());
            }
            SessionEvent::LfgResults(results) => social.apply_lfg(results.clone(), catalogs.into()),
            SessionEvent::PlayerName { guid, name, .. }
                if social.waits.iter().any(|wait| wait.guid == *guid) =>
            {
                let found = (!name.is_empty()).then_some(name.as_str());
                social.apply_player_name(*guid, found, &cache, &mut |command| {
                    let _ = commands.send(command);
                });
            }
            _ => return false,
        }
        self.item_lane.extend(social.heard.drain(..).map(|step| {
            (
                super::group::stamp(),
                super::relation_host::PacketNotice::Social(step),
            )
        }));
        true
    }
}

struct CacheNames<'a> {
    names: &'a super::names::NameCache,
    commands: &'a crossbeam_channel::Sender<ClientCommand>,
}
impl Names for CacheNames<'_> {
    fn lookup(&self, guid: u64) -> Option<String> {
        self.names
            .resolve_player(guid, super::query_cache::Ask::Event(self.commands))
            .map(str::to_owned)
    }

    fn read(&self, guid: u64) -> Option<String> {
        self.names
            .resolve_player(guid, super::query_cache::Ask::Read)
            .map(str::to_owned)
    }
}

impl ClientHost {
    pub(super) fn social_notice(&mut self, script: &mut UiScript, step: Step) {
        let Step { heard, mut lists } = step;
        self.shared.borrow_mut().social.swap_lists(&mut lists);
        match heard {
            Heard::Event(ListEvent::Friends) => script.fire_event("FRIENDLIST_UPDATE", Vec::new()),
            Heard::Event(ListEvent::Ignores) => script.fire_event("IGNORELIST_UPDATE", Vec::new()),
            Heard::Line(line) => line.show(script, &self.shared),
            Heard::Who { raw, wire } => {
                if feed::answer_goes_to_the_frame(script.who_to_ui(), raw) {
                    script.fire_event("WHO_LIST_UPDATE", Vec::new());
                } else {
                    let printed = feed::who_lines(&wire, raw, &|key| {
                        script.lua().globals().get::<String>(key).ok()
                    });
                    for line in printed {
                        super::chat::system_line(script, &self.shared, line);
                        script.signal_point(self);
                    }
                }
            }
            Heard::Lfg(reply) => script.hosted(self, |s| s.lfg_results(reply)),
        }
        script.signal_point(self);
        self.shared.borrow_mut().social.swap_lists(&mut lists);
    }
}

pub(super) fn load_dungeons(
    chain: &mut benilla_formats::Chain,
) -> Vec<benilla_ui::script::LfgDungeon> {
    match benilla_formats::load_lfg_dungeons(chain) {
        Ok(rows) => rows
            .into_iter()
            .map(|row| benilla_ui::script::LfgDungeon {
                id: row.id,
                name: row.name,
                min_level: row.min_level,
                max_level: row.max_level,
                kind: row.kind,
                side: row.side,
            })
            .collect(),
        Err(error) => {
            log::warn!("LFGDungeons.dbc failed to load: {error:#}");
            Vec::new()
        }
    }
}
