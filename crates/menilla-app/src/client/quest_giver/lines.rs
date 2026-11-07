//! Pinned631 quest chat lines and record callback owners.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{
    casting_inventory::{CastingInventory, InventoryWait},
    query_cache::Ask,
    quest_log::QuestLog,
};
use benilla_protocol::messages::QuestTemplate;
use benilla_ui::script::QuestPanel;
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FillArg {
    S(String),
    D(i64),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuestMessage {
    pub(crate) key: &'static str,
    pub(crate) args: Vec<FillArg>,
}
impl QuestMessage {
    pub(crate) fn key(key: &'static str) -> Self {
        Self { key, args: vec![] }
    }
    pub(crate) fn s(key: &'static str, value: impl Into<String>) -> Self {
        Self {
            key,
            args: vec![FillArg::S(value.into())],
        }
    }
    pub(crate) fn text(&self, get: impl Fn(&str) -> String) -> String {
        let args: Vec<_> = self
            .args
            .iter()
            .map(|a| match a {
                FillArg::S(s) => benilla_ui::strings::Arg::S(s),
                FillArg::D(d) => benilla_ui::strings::Arg::D(*d),
            })
            .collect();
        benilla_ui::strings::fill(&get(self.key), &args)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QuestEvent {
    Panel(QuestPanel, u64),
    ItemUpdate,
    Line(QuestMessage),
    RewardMoney(u32),
    AcceptConfirm { name: String, title: String },
    Fanfare,
    Tutorial(u32),
}
/// One quest chat line, raised in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuestLine {
    /// `ERR_QUEST_ACCEPTED_S` (`0x89`) with the quest's title (`0x5dde66`).
    Accepted(u32),
    /// `ERR_QUEST_COMPLETE_S` (`0x8a`) with the title, unless the quest names a next quest in its
    /// chain (`record+0x24`, `0x5dc4d7`).
    Completed(u32),
    /// `ERR_QUEST_REWARD_EXP_I` (`0x95`, `0x5dc4f9`).
    Experience(u32),
    /// `ERR_QUEST_REWARD_MONEY_S` (`0x97`, `0x5dc609`) with the coin string.
    Money(u32),
    /// `ERR_QUEST_REWARD_ITEM_S` (`0x96`, `0x5dc822`) with the item's link.
    Item(u32),
}

#[derive(Default)]
pub(crate) struct QuestLines(Vec<QuestLine>);
impl QuestLines {
    pub(crate) fn free_store_callbacks(&mut self) {
        self.0.clear();
    }
    pub(crate) fn raise(
        &mut self,
        line: QuestLine,
        log: &QuestLog,
        items: &CastingInventory,
        commands: &Sender<ClientCommand>,
    ) -> Vec<QuestEvent> {
        match line {
            QuestLine::Accepted(id) | QuestLine::Completed(id) => {
                match log.template(id, Ask::Event(commands)) {
                    Some(t) => show_quest_line(line, t),
                    None => {
                        self.0.push(line);
                        vec![]
                    }
                }
            }
            QuestLine::Experience(xp) => vec![QuestEvent::Line(QuestMessage {
                key: "ERR_QUEST_REWARD_EXP_I",
                args: vec![FillArg::D(i64::from(xp))],
            })],
            QuestLine::Money(n) => vec![QuestEvent::RewardMoney(n)],
            QuestLine::Item(entry) => match items.template(entry, 0, Ask::Event(commands)) {
                Some(t) => vec![QuestEvent::Line(item_line(entry, t))],
                None => {
                    items.wait_for(entry, InventoryWait::QuestReward);
                    self.0.push(line);
                    vec![]
                }
            },
        }
    }
    /// One item callback spends one wait; a refusal drops it without printing.
    pub(crate) fn item_answered(
        &mut self,
        entry: u32,
        items: &CastingInventory,
    ) -> Vec<QuestEvent> {
        let Some(at) = self.0.iter().position(|l| *l == QuestLine::Item(entry)) else {
            return vec![];
        };
        self.0.remove(at);
        items
            .template(entry, 0, Ask::Read)
            .map(|t| vec![QuestEvent::Line(item_line(entry, t))])
            .unwrap_or_default()
    }
    /// The query answer runs only its matching lines in their registration order.
    pub(crate) fn template_answered(&mut self, t: &QuestTemplate) -> Vec<QuestEvent> {
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.0).into_iter().partition(
            |l| matches!(l,QuestLine::Accepted(id)|QuestLine::Completed(id) if *id==t.quest_id),
        );
        self.0 = rest;
        if t.title.is_empty() {
            return vec![];
        }
        mine.into_iter()
            .flat_map(|line| show_quest_line(line, t))
            .collect()
    }
    #[cfg(test)]
    pub(crate) fn queued(&self) -> &[QuestLine] {
        &self.0
    }
}
fn show_quest_line(line: QuestLine, t: &QuestTemplate) -> Vec<QuestEvent> {
    match line {
        QuestLine::Accepted(_) => {
            let mut events = vec![QuestEvent::Line(QuestMessage::s(
                "ERR_QUEST_ACCEPTED_S",
                &t.title,
            ))];
            if t.quest_type == 1 {
                events.push(QuestEvent::Tutorial(
                    super::super::tutorial::id::ELITE_QUESTS,
                ));
            }
            events
        }
        QuestLine::Completed(_) if t.next_quest_in_chain == 0 => vec![QuestEvent::Line(
            QuestMessage::s("ERR_QUEST_COMPLETE_S", &t.title),
        )],
        _ => vec![],
    }
}
fn item_line(entry: u32, t: &benilla_protocol::ItemInfo) -> QuestMessage {
    QuestMessage::s(
        "ERR_QUEST_REWARD_ITEM_S",
        super::super::inventory::item_link_full(entry, 0, 0, 0, &t.name, t.quality),
    )
}
pub(crate) fn coin_text(copper: u32, get: &dyn Fn(&str) -> String) -> String {
    // `0x6c6260`'s split by 10000, 100 and 1.
    let (g, s, c) = (copper / 10000, copper / 100 % 100, copper % 100);
    [(g, "GOLD"), (s, "SILVER"), (c, "COPPER")]
        .into_iter()
        .filter(|&(n, _)| n != 0)
        .map(|(n, key)| format!("{n} {}", get(key)))
        .collect::<Vec<_>>()
        .join(", ")
}
