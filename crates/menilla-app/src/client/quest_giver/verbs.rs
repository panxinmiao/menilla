//! Pinned631 ui_quest/verbs.rs, borrowed canonical world and wire replace SystemParam.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{decline_leg, DeclineLeg, QuestGiver, QuestPools, QuestView};
use benilla_ui::script::{QuestCall, QuestSelect, UiScript};
use menilla_session::ClientCommand;
/// What `GetQuestReward` raises for a choice outside the offer (`0x84eda4`).
const INVALID_REWARD: &str = "Invalid reward choice in GetQuestReward([choice])";

pub(crate) struct QuestVerbs<'a> {
    pub(crate) giver: Option<&'a mut QuestGiver>,
    pub(crate) net: &'a crossbeam_channel::Sender<ClientCommand>,
    pub(crate) objects: &'a menilla_session::world::ObjectWorld,
}

impl QuestVerbs<'_> {
    /// The panel's cell `[0xbe0810]`, the source it was opened on.
    pub(crate) fn source(&self) -> Option<u64> {
        self.giver.as_deref().and_then(|g| g.npc)
    }

    /// Apply one quest call: the source a teardown zeroed the cell of, whose release and
    /// `QUEST_FINISHED` the host owes next ([`Self::teardown`]).
    pub(crate) fn apply(&mut self, script: &mut UiScript, call: QuestCall) -> Option<u64> {
        let send = |net: &crossbeam_channel::Sender<ClientCommand>, command| {
            let _ = net.send(command);
        };
        match call {
            QuestCall::ConfirmAccept => {
                // `[0xbe0840]` with no test (`0x5021e0`); a world with no window holds none.
                let quest = self.giver.as_deref().map_or(0, |g| g.confirm);
                send(&self.net, ClientCommand::QuestConfirmAccept { quest })
            }
            QuestCall::Abandon(slot) => send(&self.net, ClientCommand::QuestlogRemove { slot }),
            QuestCall::Push(quest) => send(&self.net, ClientCommand::PushQuestToParty { quest }),
            QuestCall::Select(select) => self.select(select),
            QuestCall::Accept => return self.accept(script),
            QuestCall::Decline => return self.decline(),
            QuestCall::Complete => self.complete(),
            QuestCall::Reward(choice) => self.reward(script, choice),
            QuestCall::Close => return self.teardown(true),
        }
        None
    }

    /// The teardown `0x501130(0, report)` as far as its cell: nothing with the cell zero
    /// (`0x501149`); with `report`, a sharing player in view is sent `MSG_QUEST_PUSH_RESULT`
    /// DECLINE (`0x501159`-`0x5011e0`); then the cell is zeroed (`0x501201`). The source, whose
    /// latch release (`0x50120d`) and `QUEST_FINISHED` (`0x501217`) the host runs next.
    pub(crate) fn teardown(&mut self, report: bool) -> Option<u64> {
        let source = self.giver.as_deref().and_then(|g| g.npc)?;
        // The lookup resolves only a player (`0x50116a`, type mask `0x10`).
        let sharer = self
            .objects
            .object(source)
            .and_then(|r| r.fields.object_type_mask())
            .is_some_and(|mask| mask & 0x10 != 0);
        if report && sharer {
            log::debug!("ui_quest: closing {source:#x}'s shared quest — declining it");
            let _ = self.net.send(ClientCommand::QuestPushResult {
                sharer: source,
                msg: benilla_protocol::messages::QuestShareMsg::DECLINE_QUEST,
            });
        }
        if let Some(giver) = self.giver.as_deref_mut() {
            giver.clear();
        }
        Some(source)
    }

    /// `0x5012a0` and `0x501320` over the pools, whatever panel shows: the row, less one, at most
    /// the pool's count (`cmp; ja`, `0x5012a8`, `0x501328`), the latch clear (`0x5012b3`,
    /// `0x501333`) and the active player (`0x5012d4`, `0x501352`); then `SelectActiveQuest`'s
    /// `CMSG_QUESTGIVER_COMPLETE_QUEST` (`0x501365`), or `SelectAvailableQuest`'s, for a one-click
    /// row (`0x5012e3`, `0x5012f1`), else its `CMSG_QUESTGIVER_QUERY_QUEST` (`0x50130e`), to the
    /// giver's cell, 0 once closed, and the latch (`0x5012f6`, `0x501313`, `0x50136a`).
    fn select(&mut self, select: QuestSelect) {
        let player = self.objects.active_player().is_some();
        let Some(giver) = self.giver.as_deref_mut() else {
            return;
        };
        let pools = &giver.pools;
        let (count, row) = match select.active {
            true => (
                pools.active.len(),
                pools
                    .active
                    .get(select.index.wrapping_sub(1) as usize)
                    .map(|&q| (q, false)),
            ),
            false => (
                pools.available.len(),
                pools
                    .available
                    .get(select.index.wrapping_sub(1) as usize)
                    .copied(),
            ),
        };
        let index = select.index.wrapping_sub(1) as usize;
        // The row one past the count is the cleared row (`0x500c46`).
        let Some((quest, one_click)) =
            row.or((index == count && count < QuestPools::ROWS).then_some((0, false)))
        else {
            // Deviation: the row one past a full pool is read from the cells after it (`0xbe07e0`
            // and `0xbe0828` for the available pool, `0xbdf010` for the active one), which benilla
            // does not copy, so that select sends nothing and only sets the latch the send would.
            if index == count && !giver.acted && player {
                giver.acted = true;
            }
            return;
        };
        if giver.acted || !player {
            return;
        }
        let npc = giver.npc.unwrap_or(0);
        let command = if select.active || one_click {
            ClientCommand::QuestgiverComplete { npc, quest }
        } else {
            ClientCommand::QuestgiverQuery { npc, quest }
        };
        let _ = self.net.send(command);
        giver.acted = true;
    }

    /// `0x501380`: the detail panel (`[0xbe0818] == 1`, which a close leaves), the active player
    /// and the latch clear (`0x5013b0`); then `CMSG_QUESTGIVER_ACCEPT_QUEST` to the cell, 0 once
    /// closed (`0x5013c0`), the latch (`0x5013c9`), the close `0x501130(0,0)` (`0x5013d3`) and the
    /// Quest Log tutorial (`0x5013df`).
    fn accept(&mut self, script: &mut UiScript) -> Option<u64> {
        let player = self.objects.active_player().is_some();
        let giver = self.giver.as_deref_mut()?;
        let Some(QuestView::Detail(d)) = giver.view.as_ref() else {
            return None;
        };
        if !player || giver.acted {
            return None;
        }
        let (npc, quest) = (giver.npc.unwrap_or(0), d.quest_id);
        let _ = self
            .net
            .send(ClientCommand::QuestgiverAccept { npc, quest });
        giver.acted = true;
        let closed = self.teardown(false);
        script.queue_tutorial_trigger(super::super::tutorial::id::QUEST_LOG);
        closed
    }

    /// `DeclineQuest`'s fork `0x5013f0` ([`decline_leg`]); a re-open sets the latch (`0x501479`,
    /// `0x501549`).
    fn decline(&mut self) -> Option<u64> {
        let npc = self.giver.as_deref().and_then(|g| g.npc)?;
        // The source as `0x468460` finds it, its type mask and `UNIT_NPC_FLAGS`; `None` unseen.
        let source = self.objects.object(npc).map(|r| {
            (
                r.fields.object_type_mask().unwrap_or(0),
                r.fields.unit_npc_flags(),
            )
        });
        let player = self.objects.active_player().is_some();
        let giver = self.giver.as_deref_mut()?;
        let leg = decline_leg(giver.acted, giver.close_on_cancel, source, player);
        log::debug!("ui_quest: decline on {npc:#x} — {leg:?}");
        match leg {
            DeclineLeg::Nothing => {}
            // The teardown leaves the latch clear (`0x5014aa`).
            DeclineLeg::Teardown => return self.teardown(true),
            DeclineLeg::GossipHello => {
                let _ = self.net.send(ClientCommand::GossipHello { guid: npc });
                giver.acted = true;
            }
            DeclineLeg::QuestgiverHello => {
                let _ = self.net.send(ClientCommand::QuestgiverHello { npc });
                giver.acted = true;
            }
        }
        None
    }

    /// `0x501560`: the progress panel (`[0xbe0818] == 2`), the latch clear (`0x501570`) and the
    /// active player; then `CMSG_QUESTGIVER_REQUEST_REWARD` (`0x50159f`) and the latch
    /// (`0x5015a4`).
    fn complete(&mut self) {
        let player = self.objects.active_player().is_some();
        let Some(giver) = self.giver.as_deref_mut() else {
            return;
        };
        let Some(QuestView::Progress(p)) = giver.view.as_ref() else {
            return;
        };
        if giver.acted || !player {
            return;
        }
        let (npc, quest) = (giver.npc.unwrap_or(0), p.quest_id);
        let _ = self
            .net
            .send(ClientCommand::QuestgiverRequestReward { npc, quest });
        giver.acted = true;
    }

    /// `0x5015b0`: the reward panel (`[0xbe0818] == 3`, `0x5015bb`), the active player
    /// (`0x5015e4`) and the latch clear (`0x5015f5`), each else nothing; then, with choices on
    /// offer (`0x5016c0`), the choice inside them (`0x501608`, `0x50160e`), else the verb raises,
    /// and the chosen item latched for the turn-in's line (`0x50161a`); then
    /// `CMSG_QUESTGIVER_CHOOSE_REWARD` with the choice, a negative one as 0 (`0x501627`-`0x501638`),
    /// and the latch (`0x501643`).
    fn reward(&mut self, script: &mut UiScript, choice: i32) {
        let player = self.objects.active_player().is_some();
        let Some(giver) = self.giver.as_deref_mut() else {
            return;
        };
        let Some(QuestView::Reward(o)) = giver.view.as_ref() else {
            return;
        };
        if !player || giver.acted {
            return;
        }
        let (npc, quest) = (giver.npc.unwrap_or(0), o.quest_id);
        let offered = o.choices.len() as i32;
        if offered > 0 {
            let Some(item) = usize::try_from(choice)
                .ok()
                .and_then(|i| o.choices.get(i))
                .map(|it| it.item_id)
            else {
                script.raise_in_call(INVALID_REWARD);
                return;
            };
            giver.chosen_reward = item;
        }
        let _ = self.net.send(ClientCommand::QuestgiverChooseReward {
            npc,
            quest,
            choice: choice.max(0) as u32,
        });
        giver.acted = true;
    }
}
