// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Stock player posture, inspect and duel over the live unit store and packet-place UI lane.

use std::time::Duration;

use benilla_protocol::messages::{InspectHonorStats, ObjectType};
use benilla_protocol::{ObjectFields, SessionEvent};
use benilla_ui::script::{
    live::LiveAsk, DuelRequest, HonorNow, HonorState, InspectCall, InspectHonorData,
    InspectHonorNow, InspectHonorSlot, InvSlotView, ItemRead, ItemRoll, ScriptValue, UiScript,
    UnitReach, UnitReachQuery, VisibleSlotQuery,
};
use benilla_ui::strings::{fill, Arg};
use menilla_session::{
    world::{ObjectNotice, ObjectWorld},
    ClientCommand,
};

use super::host::{display_key, SharedState};
use super::inventory::{
    items::{enchant_lines, RollCatalogs},
    live::LiveItem,
};
use super::query_cache::Ask;
use super::ClientHost;

const SPELL_EFFECT_DUEL: u32 = 83;
const SECOND: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct PlayerInteractions {
    inspect_target: u64,
    honor: InspectHonorSlot,
    duel_flag: u64,
    challenger: Option<u64>,
    countdown: Option<Countdown>,
}

struct Countdown {
    next: u32,
    remaining: Duration,
}

impl PlayerInteractions {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn waits_for_name(&self, guid: u64) -> bool {
        self.challenger == Some(guid)
    }

    fn set_inspect_target(&mut self, target: u64) -> bool {
        if self.inspect_target == target {
            return false;
        }
        self.inspect_target = target;
        let dropped = self.honor.has_data;
        // Like Benilla, do not leave stale figures underneath a new player's name.
        self.honor = InspectHonorSlot::default();
        dropped
    }

    fn receive_honor(&mut self, r: &InspectHonorStats) -> bool {
        if self.inspect_target == 0 || self.inspect_target != r.player_guid {
            return false;
        }
        let (session_hk, session_dk) = r.session_kills();
        self.honor = InspectHonorSlot {
            has_data: true,
            pending: false,
            figures: InspectHonorData {
                guid: r.player_guid,
                session_hk,
                session_dk,
                yesterday_hk: r.yesterday_hk,
                yesterday_honor: r.yesterday_honor,
                this_week_hk: r.this_week_hk,
                this_week_honor: r.this_week_honor,
                last_week_hk: r.last_week_hk,
                last_week_honor: r.last_week_honor,
                last_week_standing: r.last_week_rank,
                lifetime_hk: r.lifetime_hk,
                lifetime_dk: r.lifetime_dhk,
                highest_rank: r.highest_rank,
                rank_bar: r.rank_bar,
            },
        };
        true
    }

    fn start_countdown(&mut self, seconds: u32) {
        self.countdown = (seconds > 1).then(|| Countdown {
            next: seconds - 1,
            remaining: SECOND,
        });
    }

    /// One display line per elapsed interval, preserving the remainder after a long frame.
    pub(super) fn tick(&mut self, delta: Duration) -> Option<Notice> {
        let countdown = self.countdown.as_mut()?;
        if delta < countdown.remaining {
            countdown.remaining -= delta;
            return None;
        }
        let elapsed = delta - countdown.remaining;
        countdown.remaining = SECOND - Duration::from_nanos(u64::from(elapsed.subsec_nanos()));
        let next = countdown.next;
        countdown.next -= 1;
        if countdown.next == 0 {
            self.countdown = None;
        }
        Some(Notice::DuelSecond(next))
    }
}

pub(super) enum Notice {
    StandState(u8),
    InspectHonor(InspectHonorStats),
    DuelRequested {
        flag: u64,
        challenger: u64,
    },
    DuelBounds {
        outside: bool,
    },
    DuelComplete {
        started: bool,
    },
    DuelWinner {
        fled: bool,
        winner: String,
        loser: String,
    },
    DuelCountdown(u32),
    DuelSecond(u32),
    DuelName(u64),
}

impl Notice {
    pub(super) fn from_packet(event: &SessionEvent) -> Option<Self> {
        Some(match event {
            SessionEvent::StandStateUpdate { state } => Self::StandState(*state),
            SessionEvent::InspectHonorStats(honor) => Self::InspectHonor(honor.clone()),
            SessionEvent::DuelRequested {
                arbiter,
                challenger,
            } => Self::DuelRequested {
                flag: *arbiter,
                challenger: *challenger,
            },
            SessionEvent::DuelOutOfBounds => Self::DuelBounds { outside: true },
            SessionEvent::DuelInBounds => Self::DuelBounds { outside: false },
            SessionEvent::DuelComplete { started } => Self::DuelComplete { started: *started },
            SessionEvent::DuelWinner {
                fled,
                winner,
                loser,
            } => Self::DuelWinner {
                fled: *fled,
                winner: winner.clone(),
                loser: loser.clone(),
            },
            SessionEvent::DuelCountdown { seconds } => Self::DuelCountdown(*seconds),
            _ => return None,
        })
    }
}

impl ClientHost {
    pub(super) fn sit_or_stand_here(&mut self, script: &mut UiScript) {
        let (guid, state) = {
            let shared = self.shared.borrow();
            let Some(guid) = shared.objects.active_player() else {
                return;
            };
            let Some(player) = shared.objects.object(guid) else {
                return;
            };
            // SitOrStand (0x48b947) selects its argument from the descriptor,
            // even while a previous local prediction awaits the server echo.
            (guid, u8::from(player.fields.unit_stand_state() == 0))
        };
        self.set_posture_here(script, guid, state);
    }

    pub(super) fn set_posture_here(&mut self, script: &mut UiScript, guid: u64, state: u8) {
        let leave = {
            let shared = self.shared.borrow();
            let Some(player) = shared.objects.object(guid) else {
                return;
            };
            let mut controller = shared.controller.borrow_mut();
            controller.set_stand_state(
                &player.fields,
                shared.spell_state.precasts.contains_key(&guid),
                state,
                &shared.commands,
            )
        };
        let Some(leave) = leave else { return };
        if leave {
            self.loot_stand_here(script);
            self.stop_attack_here(script);
        }
        // Loot and combat listeners can change posture before the setter's
        // final weapon stow (0x6127cc). Read the committed state again.
        let stow = {
            let shared = self.shared.borrow();
            let Some(guid) = shared.objects.active_player() else {
                return;
            };
            let Some(player) = shared.objects.object(guid) else {
                return;
            };
            let state = shared
                .controller
                .borrow()
                .stand_state(player.fields.unit_stand_state());
            (!matches!(state, 0 | 2)).then_some(guid)
        };
        if let Some(guid) = stow {
            self.stow_now(guid);
        }
    }

    pub(super) fn player_interaction_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        let s = self.shared.borrow();
        ask.answer(|q: &UnitReachQuery| Some(self.inspect_reach(&s, q.0)))
            || ask.answer(|q: &VisibleSlotQuery| Some(self.visible_slot(&s, q)))
            || ask.answer(|_: &HonorNow| {
                Some(
                    s.objects
                        .active_player()
                        .and_then(|g| s.objects.object(g))
                        .map_or_else(HonorState::default, |r| honor_of(&r.fields)),
                )
            })
            || ask.answer(|_: &InspectHonorNow| Some(s.players.honor))
    }

    fn inspect_reach(&self, s: &SharedState, guid: u64) -> Option<UnitReach> {
        let me = s.objects.active_player()?;
        let a = s.objects.object(me)?.pose()?.position;
        let b = s.objects.object(guid)?.pose()?.position;
        let relations = s.relations(&self.catalogs);
        let unit = relations.unit(guid)?;
        let inspectable = unit.is_player
            && (guid == me
                || relations
                    .me()
                    .is_some_and(|player| relations.get().can_cooperate(&player, &unit)));
        let [x, y, z] = std::array::from_fn(|i| f64::from(a[i]) - f64::from(b[i]));
        Some(UnitReach {
            dist_sq: (z * z + x * x) + y * y,
            inspectable,
        })
    }

    fn visible_slot(&self, s: &SharedState, q: &VisibleSlotQuery) -> Option<InvSlotView> {
        if !(1..=19).contains(&q.slot) {
            return None;
        }
        let f = &s.objects.object(q.guid)?.fields;
        if f.object_type() != Some(ObjectType::Player) {
            return None;
        }
        let slot = q.slot - 1;
        let entry = f.player_visible_item_entry(slot)?;
        let roll = ItemRoll {
            enchant: f.player_visible_item_enchant(slot, 0).unwrap_or(0),
            property: f.player_visible_item_properties(slot),
            suffix_factor: 0,
        };
        let rolls = RollCatalogs {
            props: self.catalogs.inventory.random.as_ref(),
            enchants: self.catalogs.inventory.enchants.as_ref(),
            suffix_template: s.inventory.suffix_template.as_deref(),
        };
        let item = LiveItem::record(
            entry,
            roll,
            &s.casting_items,
            self.catalogs.item_displays.as_ref(),
            rolls,
        );
        let creator_guid = f.player_visible_item_creator(slot);
        Some(InvSlotView {
            item_id: entry,
            icon: item.texture(),
            count: 1,
            quality: item.quality().map_or(0, |q| q as i32),
            inventory_type: item.cached().then(|| item.inventory_type()),
            name: item.name(),
            link: item.link(),
            roll,
            creator: s
                .names
                .resolve_player(creator_guid, Ask::Read)
                .map(str::to_owned),
            creator_guid,
            enchants: enchant_lines(
                (0..7).map(|j| {
                    (
                        j,
                        f.player_visible_item_enchant(slot, j).unwrap_or(0) as i32,
                        0,
                        None,
                    )
                }),
                rolls.enchants,
            ),
            ..Default::default()
        })
    }

    pub(super) fn inspect_call(&mut self, script: &mut UiScript, call: &InspectCall) {
        let target = match call {
            InspectCall::Notify(token) => {
                let Some(target) = self.token_guid(token).filter(|&guid| guid != 0) else {
                    return;
                };
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::Inspect { target });
                target
            }
            InspectCall::Clear => 0,
            InspectCall::Honor => {
                let mut s = self.shared.borrow_mut();
                let target = s.players.inspect_target;
                if target != 0 {
                    let _ = s.commands.send(ClientCommand::InspectHonorStats { target });
                    s.players.honor.pending = true;
                }
                return;
            }
        };
        let dropped = self.shared.borrow_mut().players.set_inspect_target(target);
        if dropped {
            self.player_signal(script, "INSPECT_HONOR_UPDATE", vec![]);
        }
    }

    pub(super) fn duel_call(&mut self, script: &mut UiScript, request: &DuelRequest) {
        match *request {
            DuelRequest::StartByGuid(guid) => {
                let spell = self.duel_spell();
                if let Some(spell) = spell {
                    // The binding has already applied the protected cast gate.
                    self.unit_cast_here(script, spell, guid);
                }
            }
            DuelRequest::Accept | DuelRequest::Cancel => {
                let s = self.shared.borrow();
                let arbiter = s.players.duel_flag;
                let command = match request {
                    DuelRequest::Accept => ClientCommand::DuelAccepted { arbiter },
                    _ => ClientCommand::DuelCancelled { arbiter },
                };
                let _ = s.commands.send(command);
            }
        }
    }

    fn duel_spell(&self) -> Option<u32> {
        let catalog = &self.catalogs.spells.as_ref()?.catalog;
        self.shared
            .borrow()
            .action_state
            .book
            .spells
            .iter()
            .copied()
            .find(|id| {
                catalog
                    .get(*id)
                    .is_some_and(|row| row.effects[0] == SPELL_EFFECT_DUEL)
            })
    }

    pub(super) fn player_interaction_notice(
        &mut self,
        mut script: Option<&mut UiScript>,
        notice: Notice,
    ) {
        match notice {
            Notice::StandState(state) => self.apply_server_posture(script, state),
            Notice::InspectHonor(honor) => {
                let received = self.shared.borrow_mut().players.receive_honor(&honor);
                if let (true, Some(script)) = (received, script) {
                    self.player_signal(script, "INSPECT_HONOR_UPDATE", vec![]);
                }
            }
            Notice::DuelRequested { flag, challenger } => {
                let (ours, name) = {
                    let mut s = self.shared.borrow_mut();
                    s.players.duel_flag = flag;
                    s.players.challenger = None;
                    let ours = s.objects.self_guid() == Some(challenger);
                    if !ours && s.is_ignored_player(challenger) {
                        let _ = s
                            .commands
                            .send(ClientCommand::DuelCancelled { arbiter: flag });
                        s.players.duel_flag = 0;
                        return;
                    }
                    let name = (!ours)
                        .then(|| {
                            s.names
                                .resolve_player(challenger, Ask::Event(&s.commands))
                                .map(str::to_owned)
                        })
                        .flatten();
                    if !ours && name.is_none() {
                        s.players.challenger = Some(challenger);
                    }
                    (ours, name)
                };
                if ours {
                    if let Some(script) = script {
                        display_key(script, &self.shared, "ERR_DUEL_REQUESTED");
                        script.signal_point(self);
                    }
                    let _ = self
                        .shared
                        .borrow()
                        .commands
                        .send(ClientCommand::DuelAccepted { arbiter: flag });
                } else if let (Some(script), Some(name)) = (script, name) {
                    self.player_signal(script, "DUEL_REQUESTED", vec![ScriptValue::Str(name)]);
                }
            }
            Notice::DuelBounds { outside } => {
                if let Some(script) = script {
                    self.player_signal(
                        script,
                        if outside {
                            "DUEL_OUTOFBOUNDS"
                        } else {
                            "DUEL_INBOUNDS"
                        },
                        vec![],
                    );
                }
            }
            Notice::DuelComplete { started } => {
                let was_active = {
                    let players = &mut self.shared.borrow_mut().players;
                    players.countdown = None;
                    players.challenger = None;
                    std::mem::take(&mut players.duel_flag) != 0
                };
                if let (true, Some(script)) = (was_active, script.as_deref_mut()) {
                    if !started {
                        display_key(script, &self.shared, "ERR_DUEL_CANCELLED");
                        script.signal_point(self);
                    }
                    self.player_signal(script, "DUEL_FINISHED", vec![]);
                }
            }
            Notice::DuelWinner {
                fled,
                winner,
                loser,
            } => {
                if let Some(script) = script {
                    let key = if fled {
                        "DUEL_WINNER_RETREAT"
                    } else {
                        "DUEL_WINNER_KNOCKOUT"
                    };
                    self.duel_line(script, key, &[Arg::S(&winner), Arg::S(&loser)]);
                }
            }
            Notice::DuelCountdown(seconds) => {
                self.shared.borrow_mut().players.start_countdown(seconds);
                if let (1.., Some(script)) = (seconds, script) {
                    self.duel_line(script, "DUEL_COUNTDOWN", &[Arg::D(i64::from(seconds))]);
                }
            }
            Notice::DuelName(guid) => {
                self.duel_name_answered(script, guid);
            }
            Notice::DuelSecond(seconds) => {
                if let Some(script) = script {
                    self.duel_line(script, "DUEL_COUNTDOWN", &[Arg::D(i64::from(seconds))]);
                }
            }
        }
    }

    /// HandleStandStateUpdatePacket applies locally, without the input refusal gates or a reply.
    fn apply_server_posture(&mut self, script: Option<&mut UiScript>, state: u8) {
        let (guid, leave, stow) = {
            let shared = self.shared.borrow();
            let Some(guid) = shared.objects.active_player() else { return };
            let Some(player) = shared.objects.object(guid) else { return };
            let changed = shared.controller.borrow_mut()
                .apply_stand_state(state, player.fields.unit_stand_state());
            let drawn = shared.sheaths.state(guid, 0) != 0;
            (guid, changed && state != 0, drawn && !matches!(state, 0 | 2))
        };
        if leave {
            if let Some(script) = script {
                self.loot_move_here(script);
                self.stop_attack_here(script);
            } else {
                self.loot_move_without_vm();
                self.stop_attack_without_vm();
            }
        }
        if stow {
            self.shared.borrow_mut().request_sheath(guid, 0);
        }
    }

    fn duel_name_answered(&mut self, script: Option<&mut UiScript>, guid: u64) {
        let name = {
            let mut s = self.shared.borrow_mut();
            if s.players.challenger != Some(guid) {
                return;
            }
            s.players.challenger = None;
            s.names.resolve_player(guid, Ask::Read).map(str::to_owned)
        };
        if let (Some(script), Some(name)) = (script, name) {
            self.player_signal(script, "DUEL_REQUESTED", vec![ScriptValue::Str(name)]);
        }
    }

    fn duel_line(&mut self, script: &mut UiScript, key: &str, args: &[Arg<'_>]) {
        let text = fill(&script.global_text(key), args);
        if !text.is_empty() {
            super::chat::system_line(script, &self.shared, text);
            script.signal_point(self);
        }
    }

    fn player_signal(&mut self, script: &mut UiScript, event: &str, args: Vec<ScriptValue>) {
        script.fire_event(event, args);
        script.signal_point(self);
    }
}

/// The three player-block watches in the reference's 0x5dd8a0 table.
pub(super) fn honor_watch(
    notice: &ObjectNotice,
    world: &ObjectWorld,
) -> Option<(u16, &'static str)> {
    const BYTES_3: u16 = 195;
    const SESSION_KILLS: u16 = 1250;
    const FIELD_BYTES2: u16 = 1260;
    let ObjectNotice::Field {
        guid,
        index,
        old,
        new,
        ..
    } = *notice
    else {
        return None;
    };
    if world.active_player() != Some(guid) || old == new {
        return None;
    }
    match index {
        SESSION_KILLS => Some((index, "PLAYER_PVP_KILLS_CHANGED")),
        BYTES_3 => Some((index, "PLAYER_PVP_RANK_CHANGED")),
        FIELD_BYTES2 if (old ^ new) & 0xff != 0 => Some((index, "PLAYER_PVP_RANK_CHANGED")),
        _ => None,
    }
}

/// Our own private honor block, read at the stock Honor tab's actual call.
fn honor_of(f: &ObjectFields) -> HonorState {
    let (session_hk, session_dk) = f.player_session_kills().unwrap_or_default();
    let (yesterday_hk, yesterday_dk) = f.player_yesterday_kills().unwrap_or_default();
    let (last_week_hk, last_week_dk) = f.player_last_week_kills().unwrap_or_default();
    let (this_week_hk, _) = f.player_this_week_kills().unwrap_or_default();
    HonorState {
        session_hk,
        session_dk,
        yesterday_hk,
        yesterday_dk,
        yesterday_honor: f.player_yesterday_contribution().unwrap_or(0),
        this_week_hk,
        this_week_honor: f.player_this_week_contribution().unwrap_or(0),
        last_week_hk,
        last_week_dk,
        last_week_honor: f.player_last_week_contribution().unwrap_or(0),
        last_week_standing: f.player_last_week_rank().unwrap_or(0),
        lifetime_hk: f.player_lifetime_honorable_kills().unwrap_or(0),
        lifetime_dk: f.player_lifetime_dishonorable_kills().unwrap_or(0),
        highest_rank: f.player_honor_rank().unwrap_or(0),
        rank: f.player_pvp_rank().unwrap_or(0),
        rank_bar: f.player_honor_rank_bar().unwrap_or(0),
    }
}

#[cfg(test)]
mod tests;
