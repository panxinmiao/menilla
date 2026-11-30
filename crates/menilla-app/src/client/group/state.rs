//! Engine-independent pinned631 GroupState, retaining the source cells and callbacks.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    stamp, GroupArg as FillArg, GroupLine as UiError, GroupStamp, GroupView, RaidRow, GROUPTYPE_RAID,
};
#[cfg(test)]
use super::RosterCells;
use benilla_protocol::messages::{
    party_operation, party_result, patch_auras, GroupLootInfo, GroupMemberEntry,
    PartyMemberStatsInfo,
};
use std::collections::HashMap;
/// The group session mirror: `SMSG_GROUP_LIST` as sent plus its side state, reset on disconnect.
#[derive(Default)]
pub struct GroupState {
    /// True from any `SMSG_GROUP_LIST` naming a leader until the all-zero "you left" list.
    pub in_group: bool,
    /// 0 party, 1 raid (vmangos `GroupType`, `Group/Group.h:116-120`).
    pub group_type: u8,
    /// Our subgroup (bits 0-2) and raid-assistant bit (`0x80`).
    pub own_flags: u8,
    /// The other members in wire order; the list never contains the recipient.
    pub members: Vec<GroupMemberEntry>,
    /// The raid roster's rows below its count (`0xb712a8`, `[0xb713e0]`), as the last rebuild
    /// wrote them (`0x4ba5f0`), apart from the party slots: a raid list that names a member writes
    /// them and us after them, at row `count` (`0x5e6e6f`-`0x5e6e9c`), one that names nobody
    /// leaves the roster empty (`0x5e6e71`, the writer's count at `0x4ba8a4`), as does any list
    /// that is not a raid (`0x4ba550`), and an ending keeps them. Our row's guid is the session's
    /// own, known from the login on, and a worldport keeps it. The reference writes the active
    /// player's (`0x5e6e73`), 0 while none is set, as in a worldport's new object manager
    /// (`0x401bc0` into `0x464ff0`) until our create, and the world entry fills that zero row
    /// (`0x4ba140`). vmangos sends our create ahead of any list at login (`Map.cpp:432`,
    /// `Group.cpp:1454`), so only a list that lands mid-worldport takes that path, which is not
    /// built.
    pub(crate) raid: Vec<RaidRow>,
    /// The group events the handlers signalled, in the order they signalled them.
    pub(crate) signals: SignalLog,
    /// The name lookups the group's handlers left waiting, in the order they were added: the name
    /// cache keeps one callback list per name, links each at its tail (`0x55f177`, `0x55f2ac`,
    /// into `0x56d137`) and runs it from the head on the answer (`0x55f426`-`0x55f452`), so the
    /// waits on one guid run in this order whatever their kind ([`NameWait`]).
    pub(crate) name_waits: Vec<NameWait>,
    /// The raid roster's pending names (`[0xb713f0]`): the rows of the last rebuild whose lookup
    /// missed (`0x4ba9d0`), which each answer counts down (`0x4bad90`).
    pub(crate) raid_names_pending: u32,
    /// The leave ack, `SMSG_GROUP_UNINVITE` and `SMSG_GROUP_DESTROYED` empty the reference's party
    /// slots and leader (`0x4e84a0`, `0x4e8250(0)`) and keep its raid roster: from then
    /// [`Self::party_slots`] is empty, and the next list finds no slot held.
    pub slots_emptied: bool,
    /// The leader cell (`[0xbc75f8]`), which the endings zero.
    pub leader: u64,
    /// `GetPartyLeaderIndex`'s answer, the leader-index cell `0x84c150` plus one (`0x4e9104`): 0
    /// from the session's start (`0x4e7c9f` stores -1), then what each list's and each ending's
    /// leader store leaves ([`Self::store_leader_index`]).
    pub leader_index: u32,
    /// The loot tail, present whenever the list has members.
    pub loot: Option<GroupLootInfo>,
    /// The loot setter's stored method, master and threshold (`0xbc7600`, `0xbc7608`,
    /// `0xbc7610`): the last tail a list carried, which the next one is compared against. Nothing
    /// in the reference clears them, neither the end of a group nor a new login.
    pub loot_stored: GroupLootInfo,
    /// The last invite's inviter, for the partner probe to take (`capture::probe_partner`); the
    /// interface hears each invite as its signal ([`GroupSignal::InviteRequest`]).
    pub pending_invite: Option<String>,
    /// Each member's record by guid, seated at 1/1, patched by `SMSG_PARTY_MEMBER_STATS`, and given
    /// its online bit again by each `SMSG_GROUP_LIST` that lists the member.
    pub stats: HashMap<u64, PartyMemberStatsInfo>,
    /// The marked guid per raid-target icon 0-7 (star to skull), 0 when unset.
    pub raid_targets: [u64; 8],
    /// `/partytest` sandbox: the drain applies group intents to this mirror; a real list clears it.
    pub test: bool,
    /// Our raid lockouts, the character's rather than the group's: leaving the group keeps them.
    pub saved_instances: Vec<benilla_protocol::messages::RaidInstanceEntry>,
    /// The roster's own teardowns of the selection (`0x493910(guid, 1)`) the last list or ending
    /// raised, in its order, for the handler to resolve against the objects held
    /// ([`Self::take_released`]).
    pub(crate) released: Vec<RosterRelease>,
    /// The `RefreshNameDesc` calls the party's slot writers made, in their order, for the handler
    /// to resolve against the objects held ([`Self::take_roster_colours`]).
    pub(crate) roster_colours: Vec<RosterColour>,
    /// The token flags the party's and the raid's writers moved, in their order, for the handler
    /// to resolve against the objects held ([`Self::take_token_moves`]).
    pub(crate) token_moves: Vec<TokenMove>,
    /// While a test sets it, each signal with the roster cells as they stood when its handler
    /// signalled it, what a listener fired at that place would read.
    #[cfg(test)]
    pub(crate) signal_cells: Option<Vec<(GroupSignal, RosterCells)>>,
}

/// One name lookup a group handler left waiting on the name cache ([`GroupState::name_waits`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameWait {
    /// A party seat's: each list seats its slots through `AddPartyMember`, whose lookup
    /// (`0x4e8477`) registers the callback `0x4e8490` with no dedupe, and nothing cancels one.
    Seat(u64),
    /// A roster notice's, with its message: an arrival's lookup with the callback `0x4bacd0`
    /// (`0x4ba744`) or a departure's with `0x4bad30` (`0x4ba7e3`). Nothing cancels one
    /// (`0x4ba631` cancels only `0x4ba1b0`).
    Notice(u64, &'static str),
    /// A raid row's (`0x4ba1b0`, registered at `0x4ba9ba`). A rebuild with names pending cancels
    /// every one the old rows hold (`0x4ba631`-`0x4ba64b`, `0x55f870`) before it counts afresh
    /// (`0x4ba89e`); a roster that a list that is not a raid drops keeps its own (`0x4ba550`
    /// touches neither), so their answers still count down.
    Row(u64),
}

impl NameWait {
    /// The guid whose name it waits on.
    fn guid(self) -> u64 {
        match self {
            NameWait::Seat(guid) | NameWait::Notice(guid, _) | NameWait::Row(guid) => guid,
        }
    }
}

/// A party slot writer's `RefreshNameDesc` (`0x607080`), whose plate leg recolours the member's bar:
/// `AddPartyMember`'s on a member it seats (`0x4e83dd`), held as a player (`0x4e838d`), and
/// `ClearParty`'s on each member it empties (`0x4e8568`), held as a unit (`0x4e84d7`), ahead of the
/// slot's zeroing (`0x4e858c`). Each reads the reaction with the party slots as they stood there,
/// [`RosterColour::party`], the member's own among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RosterColour {
    pub(crate) at: GroupStamp,
    pub(crate) guid: u64,
    /// Whether the seat's (a player held) or the clear's (any unit held).
    pub(crate) seat: bool,
    pub(crate) party: [u64; 4],
}

/// A roster writer's token flags on a member, and on that member's pet, held as a unit: the party
/// seat's 0x10 and 0x20 on a member held as a player (`0x4e838d` → `0x4e839e`, `0x4e83c9` →
/// `0x4e83d6`), the clear's off one held as a unit, its pet's first (`0x4e84d7`, `0x4e8530`,
/// `0x4e8561`); the raid arrival's 0x100 and 0x200 (`0x4bab18` → `0x4bab2a`, `0x4bab55` →
/// `0x4bab65`) and the departure's, its pet's first (`0x4baa18`, `0x4baa74`, `0x4baa80`), on one
/// held as a player. Each at its own place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TokenMove {
    pub(crate) at: GroupStamp,
    pub(crate) pet_at: GroupStamp,
    pub(crate) guid: u64,
    /// The member's bits; its pet's are the next ones up.
    pub(crate) bits: u32,
    pub(crate) add: bool,
    /// Whether the member's lookup asks for a player (typemask 0x10) rather than a unit.
    pub(crate) as_player: bool,
}

impl TokenMove {
    fn now(guid: u64, bits: u32, add: bool, as_player: bool) -> Self {
        // An add tags the member then its pet; a removal the pet first.
        let (first, second) = (stamp(), stamp());
        let (at, pet_at) = if add {
            (first, second)
        } else {
            (second, first)
        };
        Self {
            at,
            pet_at,
            guid,
            bits,
            add,
            as_player,
        }
    }
}

/// A selection teardown the roster raises; the handler that applied it resolves which guid it
/// tears down while the objects stand as the packet found them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RosterRelease {
    /// `AddPartyMember` (`0x4e82d0`) seats a member the list marks offline: their guid, whether or
    /// not the object manager holds them (`0x4e8448` → `0x4e845a`).
    Offline(u64),
    /// A member leaves the roster: an ending's slots (`0x4e84a0(1)`), a party list's departed slots
    /// (`0x5e6cd7`-`0x5e6e09`) and a raid rebuild's departed rows (`0x4ba9f0`-`0x4baae4`). Each
    /// tears down the member's guid when the object manager does not hold them (`0x4e8587`,
    /// `0x5e6df7`, `0x4baad9`), else their charm, else summon, when that is set and not held
    /// (`0x4e8558`, `0x5e6dc4`, `0x4baab8`).
    Departed(u64),
}

/// What one `SMSG_GROUP_LIST` shows: its lines, and whether it plays `igPlayerInviteAccept`
/// (`0x5e6c83`-`0x5e6c8f`), the join's only sound, since `ERR_JOINED_GROUP_S`'s row has none.
#[derive(Debug, Default, PartialEq)]
pub struct ListOutcome {
    pub lines: Vec<UiError>,
    pub invite_accept: bool,
    /// Whether the list ends by asking for every raid-target icon, as a raid list that finds no
    /// roster held does (`0x4ba61c`, `0x4babf4`-`0x4bac33`).
    pub ask_raid_targets: bool,
}

/// A group event as a packet's handler signals it; only the invite carries an argument
/// (benilla-re `tables/event_args.tsv`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupSignal {
    /// `PARTY_MEMBERS_CHANGED`: every list (`0x5e6c66`), a party seat's name answer (`0x4e8495`),
    /// the raid's last pending name (`0x4badb0`) and every ending (`0x4e85c5`).
    MembersChanged,
    /// `PARTY_LEADER_CHANGED`: the leader store (`0x4e82a9`, `0x4e82c2`).
    LeaderChanged,
    /// `PARTY_LOOT_METHOD_CHANGED`: the loot store (`0x4e87fa`).
    LootMethodChanged,
    /// `RAID_ROSTER_UPDATE`: a rebuild with no name pending (`0x4babef`), a drop (`0x4ba57b`) and
    /// the last pending name (`0x4bada6`).
    RaidRosterUpdate,
    /// `RAID_TARGET_UPDATE`: every `MSG_RAID_TARGET_UPDATE` (`0x4ba348`) and every list that
    /// clears the board (`0x4ba5db`).
    RaidTargetUpdate,
    /// `PARTY_INVITE_REQUEST` with the inviter: every `SMSG_GROUP_INVITE` (`0x5e6747` →
    /// `0x48f420`, event `0x118`). Its partner is [`GroupSignal::InviteCancel`].
    InviteRequest(String),
    /// `PARTY_INVITE_CANCEL`, no argument: every `SMSG_GROUP_CANCEL` (`0x5e6784` → `0x48f440`).
    InviteCancel,
    /// `PARTY_MEMBER_ENABLE` with the member's 1-based party slot: a party member's player object
    /// created (`CGPlayer_C::PostInit`, `0x5dec35`) or brought back (`0x5deca1`), through
    /// `0x4e85d0` mode 1 (`0x4e86b6`).
    MemberEnabled(u8),
    /// `PARTY_MEMBER_DISABLE` with the slot: its release (`0x5e9aa0`), after the record snapshot
    /// `0x4e85d0` mode 0 returns the slot for (`0x5e9b78`).
    MemberDisabled(u8),
    /// A list handler's line, shown in its place among the list's signals (`0x5e6c19`,
    /// `0x5e6cc1`, `0x5e6d37`, `0x4e87fa`'s setter lines, the raid roster's).
    Line(UiError),
    /// `MSG_RAID_READY_CHECK`'s open form arms the engine's side ahead of its event: the leader's
    /// close, a member's 30 s deadline (`0x4ba535`), `we_lead` being the leader cell against the
    /// active player at the handler (`0x4ba3a0`).
    ReadyCheckRequest { we_lead: bool },
    /// `READY_CHECK`, the open form's popup for a member, after the deadline is armed
    /// (`0x4ba53a`); the leader's arm never reaches it.
    ReadyCheck,
    /// One member's answer, relayed to the leader (`0x4ba3f9`, `0x4ba405`).
    ReadyCheckAnswer { guid: u64, ready: bool },
    /// The raid rebuild's ready-check leg, at its end (`0x4bac5a`-`0x4bacb9`): the rows it wrote
    /// carry the pending flags, and with a member `gone` (the count at `0x4ba825`) the check
    /// closes for its leader once no row is both pending and online.
    RaidRebuilt { gone: bool },
    /// `TriggerTutorial(id, 0)` (`0x4b5390`) inside a list's handler: the raid rebuild's Raid
    /// Groups at its head (`0x4ba604`-`0x4ba60d`), the fire-once test and its `TUTORIAL_TRIGGER`
    /// in place.
    Tutorial(u32),
    /// `UPDATE_INSTANCE_INFO`, once per `SMSG_RAID_INSTANCE_INFO` (`0x49e1a7`, straight from
    /// `0x49e08e` when empty), with the list: `RaidFrame.lua:43` ignores the first, so the Raid
    /// Info button is decided on the second.
    InstanceInfo(Vec<benilla_protocol::messages::RaidInstanceEntry>),
}

/// The group events signalled, oldest first, each stamped where its handler signals it
/// ([`crate::lanes::stamp`]). The reference signals each inside its packet's handler
/// (`FrameScript_SignalEvent`, `0x703e50`), so the party lane fires them at their packets' places
/// among the other lanes' items, once each ([`feed::fire_group_signals`]). Sequence numbers run on
/// across trims and sessions, so a cursor into the log stays good. An entry lives two ages:
/// `feed::drain_party` ages the log every frame, and the lane, which fires every frame the
/// in-game interface is up, fires everything logged before the next age drops it. A new VM
/// starts past every entry logged before its birth (`feed::seed_vm_party`).
#[derive(Default)]
pub(crate) struct SignalLog {
    /// The sequence number of `entries[0]`.
    base: u64,
    entries: Vec<(GroupStamp, GroupSignal, GroupView)>,
    /// The log's end at the last [`Self::age`].
    aged: u64,
}

impl SignalLog {
    fn push(&mut self, signal: GroupSignal, view: GroupView) {
        self.entries.push((stamp(), signal, view));
    }

    /// One past the newest entry's sequence number.
    pub(crate) fn end(&self) -> u64 {
        self.base + self.entries.len() as u64
    }

    /// The entry with sequence number `seq` and its stamp, while the log holds it.
    pub(crate) fn at(&self, seq: u64) -> Option<&(GroupStamp, GroupSignal, GroupView)> {
        self.entries
            .get(usize::try_from(seq.checked_sub(self.base)?).ok()?)
    }

    /// The oldest sequence number the log still holds.
    pub(crate) fn first(&self) -> u64 {
        self.base
    }

    /// The entries from sequence number `cursor` on, oldest first.
    #[cfg(test)]
    pub(crate) fn since(&self, cursor: u64) -> Vec<GroupSignal> {
        let skip = cursor
            .saturating_sub(self.base)
            .min(self.entries.len() as u64);
        self.entries[skip as usize..]
            .iter()
            .map(|(_, s, _)| s.clone())
            .collect()
    }

    /// Drop the entries logged before the previous age.
    pub(crate) fn age(&mut self) {
        let fired = self
            .aged
            .saturating_sub(self.base)
            .min(self.entries.len() as u64);
        self.entries.drain(..fired as usize);
        self.base += fired;
        self.aged = self.end();
    }

    /// Drop every entry; the numbering runs on.
    fn clear(&mut self) {
        self.base = self.end();
        self.entries.clear();
        self.aged = self.base;
    }

    /// Every entry but the lines, the raid rebuild's tutorial and its ready-check leg, which
    /// leaves the log empty.
    #[cfg(test)]
    pub(crate) fn take_events(&mut self) -> Vec<GroupSignal> {
        self.take()
            .into_iter()
            .filter(|s| {
                !matches!(
                    s,
                    GroupSignal::Line(_)
                        | GroupSignal::RaidRebuilt { .. }
                        | GroupSignal::Tutorial(_)
                )
            })
            .collect()
    }

    /// Every entry, which leaves the log empty.
    #[cfg(test)]
    pub(crate) fn take(&mut self) -> Vec<GroupSignal> {
        let all = self.entries.iter().map(|(_, s, _)| s.clone()).collect();
        self.clear();
        all
    }
}

/// The message each loot method 0 to 4 shows when it changes, `0xe6` to `0xea` through the jump
/// table `0x4e880c`.
const LOOT_METHOD_KEYS: [&str; 5] = [
    "ERR_SET_LOOT_FREEFORALL",
    "ERR_SET_LOOT_ROUNDROBIN",
    "ERR_SET_LOOT_MASTER",
    "ERR_SET_LOOT_GROUP",
    "ERR_SET_LOOT_NBG",
];

/// Master loot, the only method whose looter the setter names (`0x4e8773`).
const LOOT_METHOD_MASTER: u8 = 2;

impl GroupState {
    /// The teardown's free of the handlers' name callbacks, running none (`0x55f990`); the raid's
    /// pending count stands until the next list writes it.
    pub(crate) fn free_store_callbacks(&mut self) {
        self.name_waits.clear();
    }

    /// Apply one `SMSG_GROUP_LIST` and return what it shows, in the reference's order: the party
    /// slots' joins, the new-group line, the party slots' leaves, then the raid roster's lines.
    /// Kick, leave (`0x5e690b`) and disband lines come from their opcodes. Every name is taken as
    /// held, under the name this list or the one before it gives the guid, else the empty string:
    /// [`Self::apply_list_awaiting`] is the one that says otherwise.
    #[cfg(test)]
    pub fn apply_list(
        &mut self,
        group_type: u8,
        own_flags: u8,
        members: Vec<GroupMemberEntry>,
        leader: u64,
        loot: Option<GroupLootInfo>,
        self_guid: Option<u64>,
    ) -> ListOutcome {
        let known: Vec<(u64, String)> = self
            .members
            .iter()
            .chain(&members)
            .map(|m| (m.guid, m.name.clone()))
            .collect();
        let held = move |guid: u64| {
            Some(
                known
                    .iter()
                    .rev()
                    .find(|(g, _)| *g == guid)
                    .map_or_else(String::new, |(_, name)| name.clone()),
            )
        };
        self.apply_list_awaiting(
            group_type, own_flags, members, leader, loot, self_guid, &held, &held,
        )
    }

    /// [`Self::apply_list`] told what the name cache holds: `lookup` is the handler's lookup with a
    /// callback, the name the cache holds or `None` while it is still to come, and `cached_name`
    /// the lookup with no callback, the record if held, never asking: the loot master's
    /// (`0x4e878f`) and each party leaver's (`0x5e6d2b`). Each party seat looks its member up
    /// (`0x4e8477`), each raid arrival and departure onto a held roster its notice's name
    /// (`0x4ba744`, `0x4ba7e3`), and a raid list's rebuild each row, ours included
    /// (`0x4ba9b6`-`0x4ba9c7`); a raid row that misses holds `RAID_ROSTER_UPDATE` back
    /// (`0x4babdf`) until its answer, and a notice that misses waits for its own. Each store is
    /// written where the handler writes it, so each signal's place holds what a listener there
    /// reads: the party slots ahead of `PARTY_MEMBERS_CHANGED`, then the leader, the loot cells and
    /// at last the raid rows; the records take their online bits at the end.
    pub fn apply_list_awaiting(
        &mut self,
        group_type: u8,
        own_flags: u8,
        members: Vec<GroupMemberEntry>,
        leader: u64,
        loot: Option<GroupLootInfo>,
        self_guid: Option<u64>,
        lookup: &dyn Fn(u64) -> Option<String>,
        cached_name: &dyn Fn(u64) -> Option<String>,
    ) -> ListOutcome {
        let missed = |guid: u64| lookup(guid).is_none();
        // The entry naming the active player is skipped ahead of the raid arrays and the seats
        // (`0x5e6b77`-`0x5e6b88`); the wire omits the recipient, so it drops nothing there.
        let active = self_guid.unwrap_or(0);
        let members: Vec<GroupMemberEntry> =
            members.into_iter().filter(|m| m.guid != active).collect();
        let mut out = ListOutcome::default();
        let raid = group_type == GROUPTYPE_RAID;
        // The two stores as this list finds them: the party slots unless an opcode emptied them,
        // and the raid roster, which only a list that is not a raid drops.
        let held_slots: Vec<u64> = self.party_slots().map(|m| m.guid).collect();
        let raid_held = self.raid_held();
        // "Held a group" (`0x5e6aa9`): an occupied slot (`0x5e6afb`) or a raid roster (`0x5e6b29`).
        let held = !held_slots.is_empty() || raid_held;

        let own = own_flags & 0x7f;
        let seated: Vec<&GroupMemberEntry> = members
            .iter()
            .filter(|m| m.flags & 0x7f == own)
            .take(4)
            .collect();
        // Each seat's name lookup, whose callback signals when the answer lands.
        self.name_waits.extend(
            seated
                .iter()
                .map(|m| m.guid)
                .filter(|&g| g != 0 && missed(g))
                .map(NameWait::Seat),
        );
        // The emptier ahead of the seat loop (`0x5e6b19` into `0x4e84a0(0)`) refreshes each member
        // it empties, slot by slot, then zeroes the leader cell and the index cell (`0x4e85a9`,
        // `0x4e85b5`), which the leader store fills only after the event (`0x5e6c7e`); then the
        // seat loop refreshes each member it seats into the slots it fills in order.
        self.clear_colours(&held_slots);
        // A zero guid takes no slot (`0x4e82eb`): each member fills the first one empty.
        let mut filled = [0; 4];
        for (slot, m) in seated.iter().filter(|m| m.guid != 0).enumerate() {
            filled[slot] = m.guid;
            self.token_moves.push(TokenMove::now(
                m.guid,
                benilla_ui::script::TOKEN_PARTY,
                true,
                true,
            ));
            self.roster_colours.push(RosterColour {
                at: stamp(),
                guid: m.guid,
                seat: true,
                party: filled,
            });
        }
        self.leader = 0;
        self.store_leader_index();
        for m in &seated {
            if !held {
                // Seated into no group: no line, but the chime (`0x5e6dc6`).
                out.invite_accept = true;
            } else if !raid && !held_slots.contains(&m.guid) {
                // New to a party we held, inside the seat loop (`0x5e6c19`, `0x5e6c24`).
                self.line(&mut out, UiError::s("ERR_JOINED_GROUP_S", &m.name));
                out.invite_accept = true;
            }
        }
        // The seat loop has written the party slots (`0x5e6c4a` into `0x4e82d0`); the raid rows
        // stay as the last rebuild left them until this list's (`0x5e6eb4`).
        self.members = members.clone();
        self.own_flags = own_flags;
        self.slots_emptied = false;
        // Every path of the handler reaches the event after the seat loop (`0x5e6c66`), the leave
        // list and a party's list alike, and then the leader store (`0x5e6c7e` into `0x4e8250`),
        // against a cell the handler's own emptier zeroed first (`0x5e6b19` into `0x4e84a0(0)`,
        // `0x4e85a9`): it signals for every list naming a leader, the same one included, and
        // returns on the all-zero list's 0 (`0x4e8267`).
        self.signal(GroupSignal::MembersChanged);
        self.leader = leader;
        self.store_leader_index();
        if leader != 0 {
            self.signal(GroupSignal::LeaderChanged);
        }
        // A new group we lead: one line, for the last member listed (`0x5e6c94`-`0x5e6cc1`).
        if !held && self_guid.is_some_and(|me| me == leader) {
            if let Some(last) = members.last().filter(|m| !m.name.is_empty()) {
                self.line(&mut out, UiError::s("ERR_JOINED_GROUP_S", &last.name));
            }
        }
        // Each seat's `0x4e82d0` call, its argument the row's online bit (`0x5e6c40`): a member
        // listed offline has their selection torn down (`0x4e8448` → `0x4e845a`).
        let mut released: Vec<RosterRelease> = seated
            .iter()
            .filter(|m| m.guid != 0 && !m.listed_online())
            .map(|m| RosterRelease::Offline(m.guid))
            .collect();
        // A party list's leaves: the held slots it no longer seats (`0x5e6cd7`-`0x5e6e09`), each
        // looked up with no callback (`0x5e6d15`-`0x5e6d2b`) and named only from the cache's
        // record (`0x5e6d30`-`0x5e6d37`), so a miss shows nothing, then or later; then each one's
        // teardown (`0x5e6d3f`-`0x5e6df7`).
        if !raid {
            for guid in &held_slots {
                if !seated.iter().any(|m| m.guid == *guid) {
                    if let Some(name) = cached_name(*guid) {
                        self.line(&mut out, UiError::s("ERR_LEFT_GROUP_S", name));
                    }
                    released.push(RosterRelease::Departed(*guid));
                }
            }
        }
        // The loot store (`0x5e6e52` into `0x4e86f0`) runs for a list with members, the one that
        // carries the loot tail (`0x5e6e12`): the lines of what the tail changes, then the event,
        // which it signals whatever the tail says (`0x4e87fa`), ahead of the raid legs.
        self.loot = loot;
        if let Some(loot) = loot {
            for line in self.store_loot(loot, cached_name) {
                self.line(&mut out, line);
            }
            self.signal(GroupSignal::LootMethodChanged);
        }
        if raid {
            // `0x4ba5f0` opens on Raid Groups for a list with members, every rebuild; the
            // tutorial's own bit makes it fire once (`0x4ba604`-`0x4ba60d`).
            if !members.is_empty() {
                self.signal(GroupSignal::Tutorial(0x2d));
            }
            // With names pending, the old rows' lookups are cancelled next.
            if self.raid_names_pending != 0 {
                let old: Vec<u64> = self.raid_rows().collect();
                self.name_waits
                    .retain(|w| !matches!(w, NameWait::Row(g) if old.contains(g)));
            }
            // The rows this rebuild writes: the members, then ours once any is listed
            // (`0x5e6e6f`-`0x5e6e9c`).
            let own_row = (!members.is_empty()).then(|| self_guid.unwrap_or(0));
            let new_rows: Vec<u64> = members.iter().map(|m| m.guid).chain(own_row).collect();
            let gone = raid_held && self.raid_rows().any(|g| !new_rows.contains(&g));
            // Onto a held roster (`0x4ba725`), each arrival in list order, then each departure in
            // row order, ours the last (`0x4ba7a0`-`0x4ba7fd`), so a list naming nobody sees us
            // leave too. Each is looked up with its notice's callback, a zero guid asking nothing
            // (`0x55f0aa`): a hit shows at once under the cache's name (`0x4ba74e`, `0x4ba7f8`), a
            // departure only while a player is active (`0x4ba7ee`); a miss waits for its answer
            // ([`Self::apply_player_name`]). With none held, the joined line (`0x4ba83a`).
            if raid_held {
                const ADDED: &str = "ERR_RAID_MEMBER_ADDED_S";
                const REMOVED: &str = "ERR_RAID_MEMBER_REMOVED_S";
                let old_rows: Vec<u64> = self.raid_rows().collect();
                let arrivals = new_rows.iter().filter(|g| !old_rows.contains(g));
                let departures = old_rows.iter().filter(|g| !new_rows.contains(g));
                // The rebuild's teardown of each departed row, after its rows are written
                // (`0x4ba9f0`-`0x4baae4`).
                released.extend(
                    departures
                        .clone()
                        .filter(|&&g| g != 0)
                        .map(|&g| RosterRelease::Departed(g)),
                );
                let notices: Vec<(u64, &'static str)> = arrivals
                    .map(|&g| (g, ADDED))
                    .chain(departures.map(|&g| (g, REMOVED)))
                    .filter(|&(g, _)| g != 0)
                    .collect();
                for (guid, key) in notices {
                    match lookup(guid) {
                        None => self.name_waits.push(NameWait::Notice(guid, key)),
                        Some(name) if key == ADDED || self_guid.is_some() => {
                            self.line(&mut out, UiError::s(key, name));
                        }
                        Some(_) => {}
                    }
                }
            } else {
                self.line(&mut out, UiError::key("ERR_RAID_YOU_JOINED"));
                out.ask_raid_targets = true;
            }
            // The rows (`0x4ba8a4`-`0x4ba960`), each ranked against this list's leader.
            let old_rows: Vec<u64> = if raid_held {
                self.raid_rows().collect()
            } else {
                Vec::new()
            };
            self.raid = RaidRow::rebuilt(&members, (self_guid.unwrap_or(0), own_flags), leader);
            // Each departure's token flags off, then each arrival's on (`0x4ba9f0`-`0x4baae4`,
            // `0x4bab00`-`0x4babd9`).
            let new_rows: Vec<u64> = self.raid_rows().collect();
            let moved = |rows: &[u64], others: &[u64]| -> Vec<u64> {
                rows.iter()
                    .copied()
                    .filter(|&g| g != 0 && Some(g) != self_guid && !others.contains(&g))
                    .collect()
            };
            let raid_bits = benilla_ui::script::TOKEN_RAID;
            for guid in moved(&old_rows, &new_rows) {
                self.token_moves
                    .push(TokenMove::now(guid, raid_bits, false, true));
            }
            for guid in moved(&new_rows, &old_rows) {
                self.token_moves
                    .push(TokenMove::now(guid, raid_bits, true, true));
            }
            // The rebuild counts afresh (`0x4ba89e`): each new row's lookup, ours after the
            // members' once any is listed, a zero guid asking nothing (`0x4ba9b4`). It ends in the
            // signal unless a name is pending (`0x4babdf`-`0x4babef`).
            let waits: Vec<u64> = new_rows
                .iter()
                .copied()
                .filter(|&g| g != 0 && missed(g))
                .collect();
            self.raid_names_pending = waits.len() as u32;
            self.name_waits.extend(waits.into_iter().map(NameWait::Row));
            if self.raid_names_pending == 0 {
                self.signal(GroupSignal::RaidRosterUpdate);
            }
            self.signal(GroupSignal::RaidRebuilt { gone });
        } else {
            // `0x4ba550`: a list that is not a raid drops the held roster (`0x4ba55f`), and says so
            // (`0x4ba57b`); with no roster held it signals no `RAID_ROSTER_UPDATE`. Either way it
            // then clears the raid-target board and signals (`0x4ba580`-`0x4ba5db`), the all-zero
            // list's included; vmangos resends any icons after a party's list for it
            // (`Group.cpp:1358`).
            if raid_held {
                self.line(&mut out, UiError::key("ERR_RAID_YOU_LEFT"));
                // The count zeroed between the line and the event (`0x4ba571`).
                self.raid.clear();
                self.signal(GroupSignal::RaidRosterUpdate);
            }
            self.raid_targets = [0; 8];
            self.signal(GroupSignal::RaidTargetUpdate);
        }

        // The all-zero list means "not in a group" (vmangos `Server/Packets/Group.h:257`); only
        // `leader == 0` tells it apart, since a solo leader's list is empty but names a leader.
        self.released = released;
        if leader == 0 {
            self.leave_group();
            self.store_leader_index();
            return out;
        }

        self.stats
            .retain(|guid, _| members.iter().any(|m| m.guid == *guid));
        // Each listed member's record takes its online bit from the row's status byte and keeps the
        // rest: a known member's record is passed back to `0x4e82d0` (`0x5e6ddb`-`0x5e6de8`), which
        // writes the bit last (`0x4e8361`-`0x4e837b`), and the raid roster's twin does the same to
        // its row's record (`0x4ba947`-`0x4ba960`). A member new to the roster has no record yet;
        // `net::list` seats its placeholder.
        for m in &members {
            if let Some(record) = self.stats.get_mut(&m.guid) {
                record.set_online(m.listed_online());
            }
        }

        self.in_group = true;
        self.group_type = group_type;
        // A real list ends the sandbox; `synthetic_roster` re-raises the flag after its own call.
        self.test = false;
        out
    }

    /// The loot setter `0x4e86f0`: each of the method, the master and the threshold that differs
    /// from its stored cell shows its message, in that order, and is stored. The method has a
    /// message for 0 to 4 (`0x4e880c`), none above. A master shows only when it is nonzero, the
    /// method is master loot (`0x4e8773`) and the cache holds its name (`0x4e8794`); the cell is
    /// stored either way (`0x4e87a6`).
    fn store_loot(
        &mut self,
        new: GroupLootInfo,
        cached_name: &dyn Fn(u64) -> Option<String>,
    ) -> Vec<UiError> {
        let old = std::mem::replace(&mut self.loot_stored, new);
        let mut lines = Vec::new();
        if new.method != old.method {
            lines.extend(
                LOOT_METHOD_KEYS
                    .get(usize::from(new.method))
                    .map(|k| UiError::key(k)),
            );
        }
        if new.master != old.master && new.master != 0 && new.method == LOOT_METHOD_MASTER {
            if let Some(name) = cached_name(new.master) {
                lines.push(UiError::s("ERR_NEW_LOOT_MASTER_S", name));
            }
        }
        if new.threshold != old.threshold {
            // The word is `ITEM_QUALITY<n>_DESC` (`0x4e87c9`, read by `0x703bf0`), which the line
            // reads from the VM that shows it: the interface's, which the reference has loaded
            // before it reads a world packet and a login's group list can beat here.
            lines.push(UiError::args(
                "ERR_SET_LOOT_THRESHOLD_S",
                vec![FillArg::Global(format!(
                    "ITEM_QUALITY{}_DESC",
                    new.threshold
                ))],
            ));
        }
        lines
    }

    /// Log one event where its handler signals it, behind every signal before it.
    pub(super) fn signal(&mut self, signal: GroupSignal) {
        #[cfg(test)]
        if self.signal_cells.is_some() {
            let cells = self.cells().to_owned();
            if let Some(seen) = &mut self.signal_cells {
                seen.push((signal.clone(), cells));
            }
        }
        let view = GroupView {
            cells: self.cells().to_owned(),
            records: self.stats.clone(),
        };
        self.signals.push(signal, view);
    }

    /// A member's player object entering the object manager (`enabled`) or released from it: its
    /// `PARTY_MEMBER_ENABLE` or `_DISABLE`, for a guid in a party slot (`0x4e85e5`-`0x4e8604`, the
    /// four guids at `0xbc6f48`); any other signals nothing.
    pub(crate) fn member_object(&mut self, guid: u64, enabled: bool) {
        let Some(slot) = self.party_slots().position(|m| m.guid == guid) else {
            return;
        };
        let slot = slot as u8 + 1;
        self.signal(if enabled {
            GroupSignal::MemberEnabled(slot)
        } else {
            GroupSignal::MemberDisabled(slot)
        });
    }

    /// A list's line, shown where its handler shows it (`0x496720`), among its signals.
    fn line(&mut self, out: &mut ListOutcome, line: UiError) {
        out.lines.push(line.clone());
        self.signal(GroupSignal::Line(line));
    }

    /// A name answer for `guid`, found or refused, and what it shows: a pending node runs its
    /// callbacks either way (`0x556f05`, `0x556f91`). Each party seat's signals
    /// `PARTY_MEMBERS_CHANGED` (`0x4e8495`); each raid row's counts the pending names down and,
    /// when none is left, or none was counted (`0x4bad97`), signals `RAID_ROSTER_UPDATE` then
    /// `PARTY_MEMBERS_CHANGED` (`0x4bad90`-`0x4badb0`); these read no status. Each roster
    /// notice's tests the answer's found byte (`0x4bad46`), then shows its line under the record
    /// the cache filed, `filed` (`0x4bad6b`-`0x4bad75`), and nothing for a refusal. The cache runs
    /// a name's callbacks in the order they were added, each linked at the tail (`0x55f177`,
    /// `0x55f2ac`, into `0x56d137`) and walked from the head (`0x55f426`-`0x55f452`, refused
    /// `0x55f788`-`0x55f7b9`), so the waits on `guid` run here in [`Self::name_waits`]' order,
    /// across kinds and lists.
    pub fn apply_player_name(&mut self, guid: u64, filed: Option<&str>) -> Vec<UiError> {
        let (run, kept): (Vec<NameWait>, Vec<NameWait>) = std::mem::take(&mut self.name_waits)
            .into_iter()
            .partition(|w| w.guid() == guid);
        self.name_waits = kept;
        let mut lines = Vec::new();
        for wait in run {
            match wait {
                NameWait::Seat(_) => self.signal(GroupSignal::MembersChanged),
                NameWait::Notice(_, key) => {
                    if let Some(name) = filed {
                        let line = UiError::s(key, name);
                        lines.push(line.clone());
                        self.signal(GroupSignal::Line(line));
                    }
                }
                NameWait::Row(_) => {
                    if self.raid_names_pending != 0 {
                        self.raid_names_pending -= 1;
                        if self.raid_names_pending != 0 {
                            continue;
                        }
                    }
                    self.signal(GroupSignal::RaidRosterUpdate);
                    self.signal(GroupSignal::MembersChanged);
                }
            }
        }
        lines
    }

    /// The `party1..party4` slots: our own subgroup in packet order, at most four (`0x5e6baa`
    /// compares the flags under `0x7f`), none once an ending emptied them. A slot's member can
    /// change on any resync.
    pub fn party_slots(&self) -> impl Iterator<Item = &GroupMemberEntry> {
        self.cells().party_slots()
    }

    /// `0x4e84a0` with its argument set, then `0x4e8250(0)`, as the leave acknowledgement, the kick
    /// and the disband each call them: the party slots, the leader cell and the index cell empty
    /// (`0x4e858c`, `0x4e85a9`, `0x4e85b5`), `PARTY_MEMBERS_CHANGED` signals (`0x4e85c5`), and the
    /// leader store finds the 0 already there and signals nothing (`0x4e8267`). The raid roster
    /// stays.
    fn end_party(&mut self) {
        let slots: Vec<u64> = self.party_slots().map(|m| m.guid).collect();
        self.clear_colours(&slots);
        // Each slot's teardown, the argument set (`0x4e84b0`-`0x4e8598`).
        self.released = self
            .party_slots()
            .filter(|m| m.guid != 0)
            .map(|m| RosterRelease::Departed(m.guid))
            .collect();
        self.slots_emptied = true;
        self.leader = 0;
        self.store_leader_index();
        self.signal(GroupSignal::MembersChanged);
    }

    /// The leader store `0x4e8250` onto the index cell the list's or the ending's emptier zeroed
    /// (`0x4e85b5`): a zero leader finds the zeroed leader cell and returns at once (`0x4e8267`),
    /// leaving the index 0; any other stores -1 (`0x4e827a`), then the party slot that holds it
    /// (`0x4e82b8`). [`Self::leader_index`] is the cell plus one.
    pub(super) fn store_leader_index(&mut self) {
        let leader = self.leader;
        self.leader_index = if leader == 0 {
            1
        } else {
            self.party_slots()
                .position(|m| m.guid == leader)
                .map_or(0, |i| i as u32 + 1)
        };
    }

    /// Whether the raid roster holds rows (`[0xb713e0]` above 0), what every raid reader and the
    /// next list's raid legs test (`0x4ba556`, `0x4ba61a`, `0x5e6e65`).
    pub fn raid_held(&self) -> bool {
        self.cells().raid_held()
    }

    /// The raid roster's rows in order, the one `GetRaidRosterInfo` and `raidN` read: the wire's
    /// members as listed (`0x5e6b8e`-`0x5e6ba3`, kept row for row by `0x4ba8c6`-`0x4ba8d9`), then
    /// us; empty while no roster is held.
    pub fn raid_rows(&self) -> impl Iterator<Item = u64> + '_ {
        self.cells().raid_rows()
    }

    /// The rows a raid list's rebuild would write over the members, our flags and the leader as
    /// they stand, our guid `own`, for a test that seats a raid by hand.
    #[cfg(test)]
    pub(crate) fn rebuild_raid(&mut self, own: u64) {
        self.raid = RaidRow::rebuilt(&self.members, (own, self.own_flags), self.leader);
    }

    /// The teardowns the last list or ending raised, for its handler to resolve.
    pub(crate) fn take_released(&mut self) -> Vec<RosterRelease> {
        std::mem::take(&mut self.released)
    }

    /// The token flags the last list or ending moved, in their order ([`TokenMove`]).
    pub(crate) fn take_token_moves(&mut self) -> Vec<TokenMove> {
        std::mem::take(&mut self.token_moves)
    }

    /// The colour refreshes the last list or ending made, in their order ([`RosterColour`]).
    pub(crate) fn take_roster_colours(&mut self) -> Vec<RosterColour> {
        std::mem::take(&mut self.roster_colours)
    }

    /// `ClearParty`'s walk over `slots` (`0x4e84b0`-`0x4e8598`): each member's refresh with the
    /// slots ahead of it already zeroed (`0x4e858c`) and its own and those behind still held.
    fn clear_colours(&mut self, slots: &[u64]) {
        let mut standing = [0; 4];
        for (slot, &guid) in slots.iter().take(4).enumerate() {
            standing[slot] = guid;
        }
        for slot in 0..slots.len().min(4) {
            let guid = standing[slot];
            if guid != 0 {
                let party = benilla_ui::script::TOKEN_PARTY;
                self.token_moves
                    .push(TokenMove::now(guid, party, false, false));
                self.roster_colours.push(RosterColour {
                    at: stamp(),
                    guid,
                    seat: false,
                    party: standing,
                });
            }
            standing[slot] = 0;
        }
    }

    /// `SMSG_GROUP_INVITE` (`0x5e6730`): the invite's signal, which the feed fires as
    /// `PARTY_INVITE_REQUEST` (`0x5e6747`) and follows with `ERR_INVITED_TO_GROUP_S` (`0x5e6752`).
    pub fn apply_invited(&mut self, inviter: &str) {
        self.pending_invite = Some(inviter.to_string());
        self.signal(GroupSignal::InviteRequest(inviter.to_string()));
    }

    /// `SMSG_GROUP_CANCEL` (`0x5e6770`): `PARTY_INVITE_CANCEL`, no argument (`0x5e6784` →
    /// `0x48f440`, event `0x119`); it leaves the pending invite as it is.
    pub fn apply_invite_cancelled(&mut self) {
        self.signal(GroupSignal::InviteCancel);
    }

    /// A handler's line, shown where it shows it (`0x496720`), among its signals; returned too.
    fn show(&mut self, line: UiError) -> UiError {
        self.signal(GroupSignal::Line(line.clone()));
        line
    }

    /// `SMSG_GROUP_DECLINE`: our invitee said no; only the inviter gets it.
    pub fn apply_declined(&mut self, name: &str) -> Vec<UiError> {
        vec![self.show(UiError::s("ERR_DECLINE_GROUP_S", name))]
    }

    /// `SMSG_GROUP_UNINVITE`: we were kicked; ends the party, then prints unconditionally
    /// (`0x5e6855`, `0x5e685e`, then `0x5e6865`).
    pub fn apply_uninvited(&mut self) -> Vec<UiError> {
        self.end_party();
        vec![self.show(UiError::key("ERR_UNINVITE_YOU"))]
    }

    /// `SMSG_GROUP_DESTROYED`: prints only while a party slot is occupied (`0x5e6880` tests
    /// `0x4e86d0`, the slot count), so not after a kick or in a raid whose subgroup holds only us
    /// (`0x5e688b`), then ends the party (`0x5e6898`). vmangos's two-member collapse sends none
    /// (`Group/Group.cpp:533`).
    pub fn apply_destroyed(&mut self) -> Vec<UiError> {
        let lines = if self.party_slots().next().is_some() {
            vec![self.show(UiError::key("ERR_GROUP_DISBANDED"))]
        } else {
            Vec::new()
        };
        self.end_party();
        lines
    }

    /// `SMSG_GROUP_SET_LEADER`; vmangos sends the full list right after (`Group::ChangeLeader`).
    pub fn apply_leader_changed(&mut self, name: &str, own_name: Option<&str>) -> Vec<UiError> {
        let line = if own_name == Some(name) {
            UiError::key("ERR_NEW_LEADER_YOU")
        } else {
            UiError::s("ERR_NEW_LEADER_S", name)
        };
        vec![self.show(line)]
    }

    /// `SMSG_PARTY_COMMAND_RESULT` through the reference's jump table (`0x5e6a14`): one message
    /// per result, its catalog row giving text, surface and sound (result 7 is the red error line,
    /// the rest chat). Silent, as in the reference: results past 8, `OK` for an operation other
    /// than invite or leave, and an invite ack with no name (`0x5e6923`). The leave ack also
    /// empties the slots (`0x5e68f6`).
    pub fn apply_command_result(
        &mut self,
        operation: u32,
        member: &str,
        result: u32,
    ) -> Option<UiError> {
        let named = |key: &'static str| UiError::s(key, member);
        let line = match result {
            party_result::OK => match operation {
                // The reference's guard: an invite ack with no name prints nothing.
                party_operation::INVITE if !member.is_empty() => Some(named("ERR_INVITE_PLAYER_S")),
                // The leave acknowledgement ends the party (`0x5e68f6`-`0x5e6909`).
                party_operation::LEAVE => {
                    self.end_party();
                    Some(UiError::key("ERR_LEFT_GROUP_YOU"))
                }
                _ => None,
            },
            party_result::BAD_PLAYER_NAME => Some(named("ERR_BAD_PLAYER_NAME_S")),
            party_result::TARGET_NOT_IN_GROUP => Some(named("ERR_TARGET_NOT_IN_GROUP_S")),
            party_result::GROUP_FULL => Some(UiError::key("ERR_GROUP_FULL")),
            party_result::ALREADY_IN_GROUP => Some(named("ERR_ALREADY_IN_GROUP_S")),
            party_result::NOT_IN_GROUP => Some(UiError::key("ERR_NOT_IN_GROUP")),
            party_result::NOT_LEADER => Some(UiError::key("ERR_NOT_LEADER")),
            party_result::WRONG_FACTION => Some(UiError::key("ERR_PLAYER_WRONG_FACTION")),
            party_result::IGNORING_YOU => Some(named("ERR_IGNORING_YOU_S")),
            _ => None,
        };
        line.map(|line| self.show(line))
    }

    /// `SMSG_PARTY_MEMBER_STATS`: a delta patches the record field by field (`0x5e519d`, seeded from
    /// the stored record), `_FULL` patches an emptied one (`0x5e51b1`). An aura block is patched
    /// slot by slot ([`patch_auras`]).
    pub fn apply_stats(&mut self, guid: u64, full: bool, info: PartyMemberStatsInfo) {
        if full {
            self.stats.insert(guid, PartyMemberStatsInfo::default());
        }
        let entry = self.stats.entry(guid).or_default();
        macro_rules! merge {
            ($($field:ident),* $(,)?) => {
                $(if info.$field.is_some() { entry.$field = info.$field; })*
            };
        }
        merge!(
            status,
            cur_hp,
            max_hp,
            power_type,
            cur_power,
            max_power,
            level,
            zone,
            position,
            pet_guid,
            pet_model_id,
            pet_cur_hp,
            pet_max_hp,
            pet_power_type,
            pet_cur_power,
            pet_max_power,
        );
        if info.pet_name.is_some() {
            entry.pet_name = info.pet_name;
        }
        for (record, patch) in [
            (&mut entry.auras, info.auras),
            (&mut entry.auras_negative, info.auras_negative),
            (&mut entry.pet_auras, info.pet_auras),
            (&mut entry.pet_auras_negative, info.pet_auras_negative),
        ] {
            if let Some(patch) = patch {
                patch_auras(record, &patch);
            }
        }
    }

    /// One icon of the board, cleared by guid 0.
    pub fn apply_raid_target(&mut self, icon: u8, guid: u64) {
        if let Some(slot) = self.raid_targets.get_mut(icon as usize) {
            *slot = guid;
        }
    }

    /// `MSG_RAID_TARGET_UPDATE` mode 0: one icon, and the packet's one signal (`0x4ba348`).
    pub fn apply_raid_target_update(&mut self, icon: u8, guid: u64) {
        self.apply_raid_target(icon, guid);
        self.signal(GroupSignal::RaidTargetUpdate);
    }

    /// `MSG_RAID_TARGET_UPDATE` mode 1: the whole board, an absent icon unset (`0x4ba24b`), and the
    /// packet's one signal (`0x4ba348`).
    pub fn apply_raid_target_list(&mut self, entries: &[(u8, u64)]) {
        self.raid_targets = [0; 8];
        for (icon, guid) in entries {
            self.apply_raid_target(*icon, *guid);
        }
        self.signal(GroupSignal::RaidTargetUpdate);
    }

    /// A unit's mark on the Lua `GetRaidTargetIndex` scale, 1 to 8, or 0 when unmarked.
    pub fn raid_target_index(&self, guid: u64) -> u8 {
        if guid == 0 {
            return 0;
        }
        self.raid_targets
            .iter()
            .position(|g| *g == guid)
            .map_or(0, |i| i as u8 + 1)
    }

    /// The all-zero `SMSG_GROUP_LIST`: resets the group facts only, since the feed fires events on
    /// the ready-check and lockout state's edges. The destructure has no `..`, so a new field does
    /// not compile until it is sorted onto one side.
    pub(super) fn leave_group(&mut self) {
        let GroupState {
            // Group facts.
            in_group,
            group_type,
            own_flags,
            members,
            raid,
            slots_emptied,
            leader,
            loot,
            stats,
            raid_targets,
            test,
            // Cleared with the group. The reference's side is untraced; vmangos tells an invitee
            // nothing on a disband (`Group::RemoveAllInvites`).
            pending_invite,
            // The reference's stored loot cells, which no ending clears.
            loot_stored: _,
            // The leader-index cell, which the list's own leader store writes next (`0x5e6c7e`).
            leader_index: _,
            // The lane's log: kept until `clear_session`.
            signals: _,
            // The name cache's callbacks, which no list ending touches (`0x4ba550`).
            name_waits: _,
            raid_names_pending: _,
            saved_instances: _,
            // The list's own teardowns, refreshes and token flags, raised before its reset.
            released: _,
            roster_colours: _,
            token_moves: _,
            #[cfg(test)]
                signal_cells: _,
        } = self;
        *in_group = false;
        *group_type = 0;
        *own_flags = 0;
        members.clear();
        raid.clear();
        *slots_emptied = false;
        *leader = 0;
        *loot = None;
        stats.clear();
        *raid_targets = [0; 8];
        *test = false;
        *pending_invite = None;
    }

    /// Session teardown: everything resets with the socket but the signal log's numbering, so the
    /// feed's cursor into it stays good.
    pub fn clear_session(&mut self) {
        let mut signals = std::mem::take(&mut self.signals);
        signals.clear();
        // The loot cells are the process's, not the session's: the reference's only writer
        // (`0x4e86f0`) is the list handler, and nothing resets them.
        let loot_stored = self.loot_stored;
        *self = GroupState {
            signals,
            loot_stored,
            ..GroupState::default()
        };
    }

    /// `SMSG_RAID_INSTANCE_INFO`: replaces the lockouts and signals the answer, even an empty one.
    pub fn apply_raid_instance_info(
        &mut self,
        entries: Vec<benilla_protocol::messages::RaidInstanceEntry>,
    ) {
        self.saved_instances = entries.clone();
        self.signal(GroupSignal::InstanceInfo(entries));
    }

    /// `MSG_RAID_READY_CHECK`, open form, echoed to the whole group: `0x4ba360` splits on the
    /// leader guid, and only a non-leader prints the leader's line (`0x4ba51e`), then gets the
    /// popup (`0x4ba53a`). Both arms arm the engine's side first. The line's name is the name
    /// cache's record for the leader, read with no callback (`cached_name`, `0x4ba50f` →
    /// `0x55f080`): a miss prints nothing and queries nothing (`0x4ba514`-`0x4ba516`, `0x55f120`),
    /// and the deadline and `READY_CHECK` follow either way (`0x4ba535`, `0x4ba53a`).
    pub fn apply_ready_check_request(
        &mut self,
        we_lead: bool,
        cached_name: &dyn Fn(u64) -> Option<String>,
    ) -> Vec<UiError> {
        self.signal(GroupSignal::ReadyCheckRequest { we_lead });
        if we_lead {
            return Vec::new();
        }
        let line = cached_name(self.leader)
            .map(|name| self.show(UiError::s("ERR_RAID_LEADER_READY_CHECK_START_S", name)));
        self.signal(GroupSignal::ReadyCheck);
        line.into_iter().collect()
    }

    /// `MSG_RAID_READY_CHECK`, answer form: one member's answer, forwarded to the leader alone.
    pub fn apply_ready_check_answer(&mut self, guid: u64, ready: bool) {
        self.signal(GroupSignal::ReadyCheckAnswer { guid, ready });
    }
}

impl SignalLog {
    pub(crate) fn take_stamped(&mut self) -> Vec<(GroupStamp, GroupSignal, GroupView)> {
        let entries = std::mem::take(&mut self.entries);
        self.base += entries.len() as u64;
        self.aged = self.base;
        entries
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
