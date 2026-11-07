//! Pinned631 quest sharing, bounded verdict name waits and unbounded single escort confirm.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    names::NameCache,
    query_cache::Ask,
    quest_giver::{QuestEvent, QuestMessage},
};
use benilla_protocol::messages::{QuestConfirmAccept, QuestShareMsg};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;
const NAME_WAIT_FRAMES: u32 = 120;
#[derive(Default)]
pub(crate) struct QuestShare {
    verdicts: Vec<(u64, &'static str, u32)>,
    pending_confirm: Option<QuestConfirmAccept>,
}
fn waiting(at: u32, now: u32) -> bool {
    now.wrapping_sub(at) < NAME_WAIT_FRAMES
}
impl QuestShare {
    pub(crate) fn free_store_callbacks(&mut self) {
        self.verdicts.clear();
        self.pending_confirm = None;
    }
    pub(crate) fn clear_session(&mut self) {
        self.free_store_callbacks();
    }
    fn expire(&mut self, now: u32) {
        self.verdicts.retain(|&(_, _, at)| waiting(at, now));
    }
    pub(crate) fn push_result(
        &mut self,
        member: u64,
        msg: QuestShareMsg,
        now: u32,
        names: &NameCache,
        commands: &Sender<ClientCommand>,
    ) -> Vec<QuestEvent> {
        let Some(key) = verdict_message(msg) else {
            return vec![];
        };
        self.expire(now);
        if let Some(name) = names.resolve_player(member, Ask::Event(commands)) {
            vec![QuestEvent::Line(QuestMessage::s(key, name))]
        } else {
            self.verdicts.push((member, key, now));
            vec![]
        }
    }
    pub(crate) fn confirm(
        &mut self,
        c: QuestConfirmAccept,
        names: &NameCache,
        commands: &Sender<ClientCommand>,
    ) -> Vec<QuestEvent> {
        if let Some(name) = names.resolve_player(c.sender, Ask::Event(commands)) {
            vec![QuestEvent::AcceptConfirm {
                name: name.to_owned(),
                title: c.title,
            }]
        } else {
            self.pending_confirm = Some(c);
            vec![]
        }
    }
    pub(crate) fn name_answered(&mut self, guid: u64, name: &str, now: u32) -> Vec<QuestEvent> {
        self.expire(now);
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.verdicts)
            .into_iter()
            .partition(|&(member, _, _)| member == guid);
        self.verdicts = rest;
        let confirm = self.pending_confirm.take_if(|c| c.sender == guid);
        if name.is_empty() {
            return vec![];
        }
        let mut events: Vec<_> = mine
            .into_iter()
            .map(|(_, key, _)| QuestEvent::Line(QuestMessage::s(key, name)))
            .collect();
        if let Some(c) = confirm {
            events.push(QuestEvent::AcceptConfirm {
                name: name.to_owned(),
                title: c.title,
            });
        }
        events
    }
}
fn verdict_message(msg: QuestShareMsg) -> Option<&'static str> {
    let key = match msg {
        QuestShareMsg::SHARING_QUEST => "ERR_QUEST_PUSH_SUCCESS_S",
        QuestShareMsg::CANT_TAKE_QUEST => "ERR_QUEST_PUSH_INVALID_S",
        QuestShareMsg::ACCEPT_QUEST => "ERR_QUEST_PUSH_ACCEPTED_S",
        QuestShareMsg::DECLINE_QUEST => "ERR_QUEST_PUSH_DECLINED_S",
        QuestShareMsg::TOO_FAR => "ERR_QUEST_PUSH_TOO_FAR_S",
        QuestShareMsg::BUSY => "ERR_QUEST_PUSH_BUSY_S",
        QuestShareMsg::LOG_FULL => "ERR_QUEST_PUSH_LOG_FULL_S",
        QuestShareMsg::HAVE_QUEST => "ERR_QUEST_PUSH_ONQUEST_S",
        QuestShareMsg::FINISH_QUEST => "ERR_QUEST_PUSH_ALREADY_DONE_S",
        _ => return None,
    };
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verdict_expiry_wraps_but_escort_confirm_is_not_expired() {
        let mut s = QuestShare::default();
        s.verdicts
            .push((7, "ERR_QUEST_PUSH_SUCCESS_S", u32::MAX - 59));
        s.pending_confirm = Some(QuestConfirmAccept {
            quest_id: 3,
            title: "Escort".into(),
            sender: 7,
        });
        assert!(s
            .name_answered(7, "Ally", 60)
            .iter()
            .all(|e| matches!(e, QuestEvent::AcceptConfirm { .. })));
    }
    #[test]
    fn duplicate_verdicts_keep_arrival_order_and_empty_name_spends_waits() {
        let mut s = QuestShare::default();
        s.verdicts = vec![(7, "A", 0), (8, "B", 0), (7, "C", 0)];
        assert_eq!(
            s.name_answered(7, "Ally", 119),
            vec![
                QuestEvent::Line(QuestMessage::s("A", "Ally")),
                QuestEvent::Line(QuestMessage::s("C", "Ally"))
            ]
        );
        assert!(s.name_answered(8, "", 119).is_empty());
        assert!(s.verdicts.is_empty());
    }
    #[test]
    fn all_wire_share_verdicts_have_distinct_chat_keys_unknown_has_none() {
        let keys: std::collections::HashSet<_> = (0..9)
            .map(|v| verdict_message(QuestShareMsg(v)).unwrap())
            .collect();
        assert_eq!(keys.len(), 9);
        assert!(verdict_message(QuestShareMsg(255)).is_none());
    }
}
