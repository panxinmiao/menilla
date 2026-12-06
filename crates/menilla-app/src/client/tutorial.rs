//! Pinned631 tutorial banks and the selection/reputation trigger owners.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Native ingress dispatches triggers at its source place, with no lock across Lua.
//! World-entry and input sites follow Benilla 010f9e49's tutorial state and input hooks.
use benilla_protocol::ObjectFields;
use benilla_ui::script::{ScriptValue, TutorialCall, UiScript};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;
use std::time::{Duration, Instant};
pub(crate) mod id {
    pub(crate) const QUESTGIVERS: u32 = 0x00;
    pub(crate) const MOVEMENT: u32 = 0x01;
    pub(crate) const CAMERAS: u32 = 0x02;
    pub(crate) const TARGETING: u32 = 0x03;
    pub(crate) const COMBAT_MODE: u32 = 0x04;
    pub(crate) const SPELLS_AND_ABILITIES: u32 = 0x05;
    pub(crate) const LOOTING: u32 = 0x06;
    pub(crate) const BACKPACK: u32 = 0x07;
    pub(crate) const FOOD: u32 = 0x0a;
    pub(crate) const DRINK: u32 = 0x0b;
    pub(crate) const USING_ITEMS: u32 = 0x08;
    pub(crate) const BAGS: u32 = 0x09;
    pub(crate) const LEARNING_TALENTS: u32 = 0x0c;
    pub(crate) const TRAINERS: u32 = 0x0d;
    pub(crate) const REPUTATION: u32 = 0x0f;
    pub(crate) const REPLYING_TO_TELLS: u32 = 0x10;
    pub(crate) const GROUPING: u32 = 0x11;
    pub(crate) const PLAYERS: u32 = 0x12;
    pub(crate) const VENDORS: u32 = 0x13;
    pub(crate) const QUEST_LOG: u32 = 0x14;
    pub(crate) const FRIENDS: u32 = 0x15;
    pub(crate) const CHATTING: u32 = 0x16;
    pub(crate) const EQUIPPABLE_ITEMS: u32 = 0x17;
    pub(crate) const DEATH: u32 = 0x18;
    pub(crate) const RESTED: u32 = 0x19;
    pub(crate) const FATIGUE: u32 = 0x1a;
    pub(crate) const SWIMMING: u32 = 0x1b;
    pub(crate) const BREATH: u32 = 0x1c;
    pub(crate) const RESTING: u32 = 0x1d;
    pub(crate) const HEARTHSTONES: u32 = 0x1e;
    pub(crate) const PVP_COMBAT: u32 = 0x1f;
    pub(crate) const TRAVEL: u32 = 0x22;
    pub(crate) const SPELLBOOK: u32 = 0x27;
    pub(crate) const ELITE_QUESTS: u32 = 0x28;
    pub(crate) const WELCOME: u32 = 0x29;
    pub(crate) const UNAVAILABLE_QUEST_GIVERS: u32 = 0x2a;
    pub(crate) const RANGED_WEAPONS: u32 = 0x2b;
    pub(crate) const AMMUNITION: u32 = 0x2c;
    pub(crate) const RAID_GROUPS: u32 = 0x2d;
    pub(crate) const MEETING_STONES: u32 = 0x2e;
    pub(crate) const BATTLEGROUND_QUEUE: u32 = 0x2f;
    pub(crate) const PORT_TO_BATTLEGROUND: u32 = 0x30;
    pub(crate) const KEYRINGS: u32 = 0x31;
}

/// Level thresholds in SMSG_LEVELUP_INFO's reference handler order.
pub(super) const LEVEL_TRIGGERS: [(i32, u32); 8] = [
    (3, id::CHATTING),
    (4, id::TRAINERS),
    (4, id::CAMERAS),
    (5, 0x26), // Groups
    (7, id::FRIENDS),
    (7, 0x25), // Professions
    (8, 0x20), // Jumping
    (10, id::LEARNING_TALENTS),
];

/// What StopAttack (`0x5ecac0`) reads of the active player for its two tutorials, the stop's
/// own site (`0x5ecaf7`-`0x5ecb54`): Food (`0x0a`) below half health, Drink (`0x0b`) for a mana
/// user (`UNIT_FIELD_BYTES_0` byte 3 zero, `0x5ecb22`) below half mana, or with no maximum at all
/// (`0x5ecb2c`-`0x5ecb37`). Each ratio is signed (`fild`) and strictly below `0.5` (`0x7ffa24`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LowVitals {
    food: bool,
    drink: bool,
}

impl LowVitals {
    /// The two tests off the active player's descriptor; nothing without one.
    pub(crate) fn of(own: Option<&ObjectFields>) -> Self {
        let Some(f) = own else {
            return Self::default();
        };
        // A 0 maximum divides to an infinity or NaN, neither below half (`0x5ecb0e`).
        let below_half = |cur: Option<u32>, max: Option<u32>| {
            let (cur, max) = (cur.unwrap_or(0) as i32, max.unwrap_or(0) as i32);
            f64::from(cur) / f64::from(max) < 0.5
        };
        let max_mana = f.unit_max_power(0).unwrap_or(0);
        Self {
            food: below_half(f.unit_health(), f.unit_max_health()),
            drink: f.unit_power_type() == 0
                && (max_mana == 0 || below_half(f.unit_power(0), Some(max_mana))),
        }
    }

    /// The tutorials owed, in the stop's order.
    pub(crate) fn tutorials(self) -> impl Iterator<Item = u32> {
        [(self.food, id::FOOD), (self.drink, id::DRINK)]
            .into_iter()
            .filter_map(|(owed, id)| owed.then_some(id))
    }
}

/// What `SetSelection`'s tutorial ladder reads of the unit it lit, against the active player.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SelectFacts {
    /// Type bit 4 (`0x493792`).
    pub(crate) player: bool,
    /// The active player's own guid (`0x4937a1`-`0x4937a7`).
    pub(crate) me: bool,
    /// `CanCooperate(player, unit)` (`0x4937e0`).
    pub(crate) cooperates: bool,
    /// The active player's `UNIT_FIELD_LEVEL` (`0x4937f2`).
    pub(crate) my_level: i32,
    /// `CanAttack(player, unit)` (`0x49380a`).
    pub(crate) attackable: bool,
    /// `UNIT_NPC_FLAGS` bit 3, flight master (`0x49382d`).
    pub(crate) flight_master: bool,
}

/// `SetSelection`'s ladder, first match: Players for another player while its fire-once bit is
/// clear (`0x4937af`, else it falls through), Grouping for a cooperative player at the active
/// player's level 5 or more, Combat Mode for an attackable unit, Travel for a flight master.
pub(crate) fn select_tutorial(f: SelectFacts, players_fired: bool) -> Option<u32> {
    if f.player && !f.me && !players_fired {
        Some(id::PLAYERS)
    } else if f.player && f.cooperates && f.my_level >= 5 {
        Some(id::GROUPING)
    } else if f.attackable {
        Some(id::COMBAT_MODE)
    } else if f.flight_master {
        Some(id::TRAVEL)
    } else {
        None
    }
}

/// The Targeting popup's delay at its one site (`0x514a8d mov edx,0x2710`).
pub(crate) const TARGETING_DELAY_MS: u32 = 10_000;
const MOVEMENT_SILENCE: Duration = Duration::from_secs(90);

/// A send the acknowledges and the verbs owe the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TutorialSend {
    Flag(u32),
    Clear,
    Reset,
}

/// A bank bit, byte-wise: the client's `id >> 5` dword indexing on little-endian dwords.
fn bank_bit(bank: &[u8], id: u32) -> Option<bool> {
    bank.get((id >> 3) as usize)
        .map(|b| b & (1 << (id & 7)) != 0)
}

fn set_bank_bit(bank: &mut [u8], id: u32) {
    if let Some(b) = bank.get_mut((id >> 3) as usize) {
        *b |= 1 << (id & 7);
    }
}

#[derive(Default)]
pub(crate) struct TutorialState {
    fire_once: Option<Vec<u8>>,
    acknowledged: Option<Vec<u8>>,
    timers: Vec<(u32, Instant)>,
    sends: Vec<TutorialSend>,
    movement_idle_since: Option<Instant>,
    swimming: Option<bool>,
    motion_tips: Vec<u32>,
}
impl TutorialState {
    pub(crate) fn enabled(&self) -> bool {
        self.acknowledged
            .as_ref()
            .is_some_and(|b| b.iter().any(|&byte| byte != 0xff))
    }
    pub(crate) fn apply(
        &mut self,
        call: TutorialCall,
        commands: &Sender<ClientCommand>,
    ) -> Option<u32> {
        match call {
            TutorialCall::Trigger(id) => return self.trigger(id, 0, Instant::now()),
            TutorialCall::Flag(id) => self.acknowledge(id),
            TutorialCall::Clear => self.clear(),
            TutorialCall::Reset => self.reset(),
        }
        self.flush(commands);
        None
    }
    pub(crate) fn selected(&mut self, facts: SelectFacts) -> Option<u32> {
        select_tutorial(facts, self.has_fired(id::PLAYERS)).and_then(|id| self.fire_now(id))
    }
    pub(crate) fn flush(&mut self, commands: &Sender<ClientCommand>) {
        for send in std::mem::take(&mut self.sends) {
            let command = match send {
                TutorialSend::Flag(id) => ClientCommand::TutorialFlag { id },
                TutorialSend::Clear => ClientCommand::TutorialClear,
                TutorialSend::Reset => ClientCommand::TutorialReset,
            };
            let _ = commands.send(command);
        }
    }
    /// `SMSG_TUTORIAL_FLAGS`: both banks copied from the payload.
    pub(crate) fn apply_flags(&mut self, bytes: &[u8]) {
        self.fire_once = Some(bytes.to_vec());
        self.acknowledged = Some(bytes.to_vec());
    }

    /// The bring-up `0x4b5330`: both banks zeroed if present (the bit count stays).
    pub(crate) fn world_enter(&mut self) {
        self.movement_idle_since = Some(Instant::now());
        self.swimming = None;
        self.motion_tips.clear();
        for bank in [&mut self.fire_once, &mut self.acknowledged]
            .into_iter()
            .flatten()
        {
            bank.iter_mut().for_each(|b| *b = 0);
        }
    }

    /// The teardown `0x4b5380`: every pending timer flushed, and what the lane held for the
    /// interface that was up.
    pub(crate) fn world_leave(&mut self) {
        self.timers.clear();
        self.movement_idle_since = None;
        self.swimming = None;
        self.motion_tips.clear();
    }

    /// The movement emitter acknowledges Movement before arming Targeting (0x514a88).
    pub(crate) fn moved(&mut self, now: Instant, commands: &Sender<ClientCommand>) {
        self.movement_idle_since = None;
        self.acknowledge(id::MOVEMENT);
        self.flush(commands);
        let _ = self.trigger(id::TARGETING, TARGETING_DELAY_MS, now);
    }

    pub(crate) fn mouselooked(&mut self, commands: &Sender<ClientCommand>) {
        self.acknowledge(id::CAMERAS);
        self.flush(commands);
    }

    /// The source post-net idle pass (0x483000).
    fn movement_idle(&mut self, now: Instant) -> Option<u32> {
        self.movement_idle_since
            .take_if(|at| now.saturating_duration_since(*at) >= MOVEMENT_SILENCE)?;
        Some(id::MOVEMENT)
    }

    /// StartSwimming fires only on a later dry-to-wet edge (0x60dfa1).
    pub(crate) fn observe_motion(&mut self, now: Instant, swimming: Option<bool>) {
        let movement = self.movement_idle(now);
        let swimming = swimming
            .is_some_and(|sample| self.swimming.replace(sample) == Some(false) && sample);
        for id in movement.into_iter().chain(swimming.then_some(id::SWIMMING)) {
            if let Some(published) = self.fire_now(id) {
                self.motion_tips.push(published);
            }
        }
    }

    /// The motion events keep their original fire-once decision until a VM
    /// can receive them.
    pub(crate) fn take_motion_tips(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.motion_tips)
    }

    /// `TriggerTutorial(id, delayMs)` (`0x4b5390`): the published id to fire now for no delay;
    /// else the timer armed and nothing yet.
    pub(crate) fn trigger(&mut self, id: u32, delay_ms: u32, now: Instant) -> Option<u32> {
        let published = self.fire_now(id)?;
        if delay_ms == 0 {
            return Some(published);
        }
        self.timers
            .push((id, now + Duration::from_millis(u64::from(delay_ms))));
        None
    }

    /// `0x4b5390`'s fire-once test: bank A's bit for `id` tested and set, and the published id
    /// (`id + 1`) for the caller to fire, at once with no delay ([`fire_published`]). `None` with
    /// no bank yet, the bit already set, or an id past the bank (the reference would overrun).
    pub(crate) fn fire_now(&mut self, id: u32) -> Option<u32> {
        let bank = self.fire_once.as_mut()?;
        (bank_bit(bank, id) == Some(false)).then(|| {
            set_bank_bit(bank, id);
            id + 1
        })
    }

    /// Bank A's bit for `id`, as `SetSelection` tests Players' directly (`0x4937a9`-`0x4937af`);
    /// clear with no bank.
    pub(crate) fn has_fired(&self, id: u32) -> bool {
        self.fire_once
            .as_deref()
            .and_then(|bank| bank_bit(bank, id))
            .unwrap_or(false)
    }

    /// `SetTutorialFlag(id)` (`0x4b54c0`): bank B's bit gates, both banks set, the id's timer
    /// cancelled, the 0-based id sent. The reference dereferences an absent bank B; here it is a
    /// no-op.
    pub(crate) fn acknowledge(&mut self, id: u32) {
        let Some(bank_b) = self.acknowledged.as_mut() else {
            return;
        };
        if bank_bit(bank_b, id) != Some(false) {
            return;
        }
        self.timers.retain(|(t, _)| *t != id);
        set_bank_bit(bank_b, id);
        if let Some(bank_a) = self.fire_once.as_mut() {
            set_bank_bit(bank_a, id);
        }
        self.sends.push(TutorialSend::Flag(id));
    }

    /// `ClearTutorials()`: the timers flushed, every bit of both banks set, the empty clear sent.
    fn clear(&mut self) {
        self.timers.clear();
        for bank in [&mut self.fire_once, &mut self.acknowledged]
            .into_iter()
            .flatten()
        {
            bank.iter_mut().for_each(|b| *b = 0xFF);
        }
        self.sends.push(TutorialSend::Clear);
    }

    /// `ResetTutorials()`: every bit of both banks cleared, the timers kept, the empty reset sent.
    fn reset(&mut self) {
        for bank in [&mut self.fire_once, &mut self.acknowledged]
            .into_iter()
            .flatten()
        {
            bank.iter_mut().for_each(|b| *b = 0);
        }
        self.sends.push(TutorialSend::Reset);
    }

    /// `ProcessTutorialTimers`: the published ids of every due node, which fire the same cue and
    /// event untested.
    pub(crate) fn tick(&mut self, now: Instant) -> Vec<u32> {
        let mut due = Vec::new();
        self.timers.retain(|&(id, at)| {
            if at <= now {
                due.push(id + 1);
                false
            } else {
                true
            }
        });
        due
    }

    #[cfg(test)]
    fn bits(&self) -> (Option<&[u8]>, Option<&[u8]>) {
        (self.fire_once.as_deref(), self.acknowledged.as_deref())
    }
}

/// The real cue is delivered to the audio owner ahead of the UI event.
pub(crate) fn fire_published(
    script: &mut UiScript,
    published: u32,
    cue: impl FnOnce(&'static str),
) {
    cue("TutorialPopup");
    script.fire_event(
        "TUTORIAL_TRIGGER",
        vec![ScriptValue::Int(i64::from(published))],
    );
}
#[cfg(test)]
mod tests {
    use super::*;

    fn banked() -> TutorialState {
        let mut t = TutorialState::default();
        t.apply_flags(&[0u8; 32]);
        t
    }

    /// StopAttack's tests (`0x5ecaf7`-`0x5ecb54`): each ratio strictly below half; Drink only
    /// for a mana user, and for one with no maximum mana at all (`0x5ecb37`); a 0 maximum
    /// health is no Food.
    #[test]
    fn the_stops_food_and_drink_tests_read_the_bytes_thresholds() {
        use benilla_protocol::ObjectFields;
        // Health 22, max 28; power1 23, max 29; `UNIT_FIELD_BYTES_0` 36, byte 3 the power type.
        let low = |health: u32, max_health: u32, power_type: u32, mana: u32, max_mana: u32| {
            let store = ObjectFields::from_pairs(&[
                (22, health),
                (28, max_health),
                (23, mana),
                (29, max_mana),
                (36, power_type << 24),
            ]);
            LowVitals::of(Some(&store)).tutorials().collect::<Vec<_>>()
        };
        assert_eq!(low(49, 100, 0, 49, 100), [id::FOOD, id::DRINK]);
        assert!(
            low(50, 100, 0, 50, 100).is_empty(),
            "half is not below half"
        );
        assert_eq!(low(100, 100, 1, 0, 100), [] as [u32; 0], "rage: no Drink");
        assert_eq!(
            low(100, 100, 0, 0, 0),
            [id::DRINK],
            "no maximum mana: Drink"
        );
        assert!(low(0, 0, 1, 0, 0).is_empty(), "0/0 is NaN: no Food");
        assert!(LowVitals::of(None).tutorials().next().is_none());
    }

    /// No bank: silent. A clear bit: set in A only, the event owed, nothing sent. Twice: once.
    #[test]
    fn the_trigger_fires_once_per_bank_a_and_never_sends() {
        let now = Instant::now();
        let mut t = TutorialState::default();
        assert_eq!(t.trigger(id::WELCOME, 0, now), None, "no bank yet: silent");
        let mut t = banked();
        assert_eq!(
            t.trigger(id::WELCOME, 0, now),
            Some(id::WELCOME + 1),
            "published as id + 1"
        );
        assert_eq!(t.trigger(id::WELCOME, 0, now), None, "once");
        let (a, b) = t.bits();
        assert_eq!(bank_bit(a.unwrap(), id::WELCOME), Some(true));
        assert_eq!(
            bank_bit(b.unwrap(), id::WELCOME),
            Some(false),
            "bank B untouched"
        );
        assert!(t.sends.is_empty(), "the trigger sends nothing");
        assert_eq!(t.trigger(300, 0, now), None, "past the bank: a no-op");
    }

    #[test]
    fn movement_acknowledges_once_and_arms_targeting_from_the_first_input() {
        let now = Instant::now();
        let (commands, out) = crossbeam_channel::unbounded();
        let mut t = banked();
        t.world_enter();
        t.movement_idle_since = Some(now);
        assert_eq!(t.movement_idle(now + Duration::from_secs(1)), None);
        t.moved(now + Duration::from_secs(2), &commands);
        assert!(matches!(
            out.try_recv().unwrap(),
            ClientCommand::TutorialFlag { id: id::MOVEMENT }
        ));
        t.moved(now + Duration::from_secs(3), &commands);
        assert!(out.try_recv().is_err());
        assert!(t.tick(now + Duration::from_millis(11_999)).is_empty());
        assert_eq!(t.tick(now + Duration::from_secs(12)), [id::TARGETING + 1]);
        assert_eq!(t.movement_idle(now + MOVEMENT_SILENCE), None);

        t.world_leave();
        t.world_enter();
        t.movement_idle_since = Some(now);
        assert_eq!(t.movement_idle(now + Duration::from_secs(89)), None);
        assert_eq!(t.movement_idle(now + MOVEMENT_SILENCE), Some(id::MOVEMENT));
        assert_eq!(t.movement_idle(now + MOVEMENT_SILENCE), None);
    }

    #[test]
    fn motion_tips_wait_for_the_interface_and_clear_on_world_leave() {
        let now = Instant::now();
        let mut t = banked();
        t.world_enter();
        t.movement_idle_since = Some(now);
        t.observe_motion(now, Some(false));
        t.observe_motion(now + MOVEMENT_SILENCE, Some(true));
        t.observe_motion(now + MOVEMENT_SILENCE, Some(true));
        assert_eq!(t.take_motion_tips(), [id::MOVEMENT + 1, id::SWIMMING + 1]);
        assert!(t.take_motion_tips().is_empty());
        t.world_enter();
        t.observe_motion(now, Some(false));
        t.observe_motion(now, Some(true));
        t.world_leave();
        assert!(t.take_motion_tips().is_empty());
    }

    /// The delayed leg holds the id until due; an acknowledge cancels it.
    #[test]
    fn a_delayed_trigger_waits_and_an_acknowledge_cancels_it() {
        let now = Instant::now();
        let mut t = banked();
        assert_eq!(t.trigger(id::TARGETING, TARGETING_DELAY_MS, now), None);
        assert!(
            t.tick(now + Duration::from_millis(9_999)).is_empty(),
            "not yet"
        );
        assert_eq!(
            t.tick(now + Duration::from_millis(10_000)),
            [id::TARGETING + 1]
        );

        let mut t = banked();
        t.trigger(id::TARGETING, TARGETING_DELAY_MS, now);
        t.acknowledge(id::TARGETING);
        assert!(
            t.tick(now + Duration::from_millis(20_000)).is_empty(),
            "the acknowledge cancelled the timer"
        );
        assert_eq!(t.sends, vec![TutorialSend::Flag(id::TARGETING)]);
    }

    /// The acknowledge: bank B gates, both banks set, one send; a second is silent; absent bank
    /// B is a no-op.
    #[test]
    fn the_acknowledge_sets_both_banks_and_sends_once() {
        let mut t = TutorialState::default();
        t.acknowledge(id::CHATTING);
        assert!(t.sends.is_empty(), "no bank: nothing");
        let mut t = banked();
        t.acknowledge(id::CHATTING);
        t.acknowledge(id::CHATTING);
        assert_eq!(t.sends, vec![TutorialSend::Flag(id::CHATTING)]);
        let (a, b) = t.bits();
        assert_eq!(bank_bit(a.unwrap(), id::CHATTING), Some(true));
        assert_eq!(bank_bit(b.unwrap(), id::CHATTING), Some(true));
        // Acknowledged first: the later trigger is silent (A ⊇ B).
        assert_eq!(t.trigger(id::CHATTING, 0, Instant::now()), None);
    }

    /// Clear sets every bit and flushes the timers; Reset clears every bit and keeps them.
    #[test]
    fn clear_and_reset_write_both_banks() {
        let now = Instant::now();
        let mut t = banked();
        t.trigger(id::TARGETING, TARGETING_DELAY_MS, now);
        t.clear();
        assert!(t.timers.is_empty(), "clear flushes the timers");
        let (a, b) = t.bits();
        assert!(a.unwrap().iter().all(|&x| x == 0xFF) && b.unwrap().iter().all(|&x| x == 0xFF));
        t.reset();
        t.trigger(id::TARGETING, TARGETING_DELAY_MS, now);
        assert_eq!(
            t.timers.len(),
            1,
            "a cleared bank lets the trigger through again"
        );
        t.reset();
        assert_eq!(t.timers.len(), 1, "reset does NOT flush the timers");
        let (a, b) = t.bits();
        assert!(a.unwrap().iter().all(|&x| x == 0) && b.unwrap().iter().all(|&x| x == 0));
        assert_eq!(
            t.sends,
            vec![
                TutorialSend::Clear,
                TutorialSend::Reset,
                TutorialSend::Reset
            ]
        );
    }

    /// World enter zeroes present banks and keeps their size; the packet fills both.
    #[test]
    fn world_enter_zeroes_and_the_packet_fills() {
        let mut t = TutorialState::default();
        t.world_enter();
        assert!(t.fire_once.is_none(), "no bank: nothing to zero");
        t.apply_flags(&[0xFFu8; 4]);
        t.world_enter();
        let (a, b) = t.bits();
        assert_eq!(a.unwrap(), &[0u8; 4]);
        assert_eq!(b.unwrap(), &[0u8; 4]);
        assert_eq!(bank_bit(a.unwrap(), 31), Some(false));
        assert_eq!(bank_bit(a.unwrap(), 32), None, "past a 4-byte bank");
    }
}
