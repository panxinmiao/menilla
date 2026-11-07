//! Pinned631 questgiver cells, verb gates and reward reads.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Statuses remain QuestStatuses; templates remain QuestLog.
use super::{actions::Spells, casting_inventory::CastingInventory, query_cache::Ask};
use benilla_protocol::messages::{
    QuestDetails, QuestGiverList, QuestOfferReward, QuestRequestItems, QuestRewardItem,
};
use benilla_ui::script::{QuestItemView, QuestPanel, QuestRewardSpell, QuestState};
mod lines;
pub(crate) mod verbs;
pub(crate) use lines::{coin_text, FillArg, QuestEvent, QuestLine, QuestLines, QuestMessage};
#[cfg(test)]
pub(super) mod tests;
/// The wire packet that opened the current panel.
pub(crate) enum QuestView {
    Greeting(QuestGiverList),
    Detail(QuestDetails),
    Progress(QuestRequestItems),
    Reward(QuestOfferReward),
}

/// The open questgiver window; the per-guid dialog statuses survive a close.
#[derive(Default)]
pub(crate) struct QuestGiver {
    /// Source LatchRefreshes, distinct from packet-driven marker reask.
    latch_refreshes: u32,
    pub(crate) completed_fanfare: bool,
    /// The panel's source: an NPC, a GameObject, a quest-starter item or a sharing player.
    pub(crate) npc: Option<u64>,
    pub(crate) view: Option<QuestView>,
    /// The reference's latch `0xbe0824`, written by DETAILS and OFFER_REWARD (`0x500ef0`) and by
    /// REQUEST_ITEMS' `closeOnCancel` (`0x501070`), and zeroed only on world enter (`0x500af0`).
    /// Non-zero turns a plain unit's decline into the silent teardown ([`decline_leg`]). vmangos
    /// sends 1 on every DETAILS and OFFER_REWARD; REQUEST_ITEMS carries 1 on a single-quest
    /// auto-open and 0 on `COMPLETE_QUEST` (`QuestHandler.cpp:390-395`).
    pub(crate) close_on_cancel: u32,
    /// The reference's already-acted latch `0xbe0844`, set by `AcceptQuest` and by a re-opening
    /// `DeclineQuest`, which keeps the panel up; both refuse while it is set (`0x5013a8`,
    /// `0x5013fe`) until a panel publish clears it ([`Self::open`]).
    pub(crate) acted: bool,
    /// The reference's `0xbe0828`: the chosen reward's item id, latched by `GetQuestReward`
    /// (`0x50161a`) for the turn-in's item line (`0x5dc676`-`0x5dc6c6`), and zeroed by a panel
    /// publish (`0x500d8c`), world enter (`0x500b15`) and the turn-in.
    pub(crate) chosen_reward: u32,
    /// The greeting's two pools, which only the selects read.
    pub(crate) pools: QuestPools,
    /// The reference's `0xbe0840`: the last escort confirm's quest, written by its packet
    /// (`0x5019c7`), never cleared, and sent by `ConfirmAcceptQuest` (`0x5021e0`).
    pub(crate) confirm: u32,
    /// The cells the getters read ([`live`]).
    pub(crate) cells: QuestCells,
}

/// The panel's cells the getters read, each written by its panel's setters and kept past a close
/// until another writes it: the texts by `0x500bd0` (a greeting clearing all six first,
/// `0x500c88`-`0x500ca6`) and `0x500dc0`, the pools by the greeting's appends (`0x500e40`,
/// `0x500e90`), the rows, title, money and spell by `0x500ef0` (an offer or a reward) and the
/// required rows, title, flag and wanted money by `0x501070` (a progress). The world entry zeroes
/// all but the reward money and the spell (`0x500af0`).
#[derive(Clone, Debug, Default)]
pub(crate) struct QuestCells {
    /// The texts, the pools' titles and levels, the money and the flag; the rows are below.
    pub(crate) state: QuestState,
    pub(crate) choices: Vec<QuestRewardItem>,
    pub(crate) rewards: Vec<QuestRewardItem>,
    pub(crate) required: Vec<QuestRewardItem>,
    /// `0xbe0830`, the reward spell's id.
    pub(crate) reward_spell: u32,
    /// `0xbe081c`, the last panel's quest id (0 for a greeting), stored by every panel
    /// (`0x500d6e`) and zeroed at world enter (`0x500b01`).
    pub(crate) quest: u32,
}

impl QuestCells {
    /// `view`'s setters, each text through `expand` (`0x506f70`).
    fn write(&mut self, view: &QuestView, expand: &dyn Fn(&str) -> String) {
        // `0x500bd0`: the expansion, an empty one stored as `" "` (`0x500cd8`).
        let text = |src: &str| match expand(src) {
            t if t.is_empty() => " ".to_string(),
            t => t,
        };
        // `0x500ef0` and `0x501070` store the title as sent, an empty one as `" "` (`0x501008`).
        let title = |t: &str| if t.is_empty() { " " } else { t }.to_string();
        self.quest = match view {
            QuestView::Greeting(_) => 0,
            QuestView::Detail(d) => d.quest_id,
            QuestView::Progress(p) => p.quest_id,
            QuestView::Reward(o) => o.quest_id,
        };
        let st = &mut self.state;
        match view {
            QuestView::Greeting(l) => {
                *st = QuestState {
                    panel: QuestPanel::Greeting,
                    greeting: text(&l.greeting),
                    ..QuestState {
                        reward_money: st.reward_money,
                        required_money: st.required_money,
                        completable: st.completable,
                        ..QuestState::default()
                    }
                };
                for q in &l.quests {
                    let (titles, levels) = if row_is_active(q.icon) {
                        (&mut st.active_titles, &mut st.active_levels)
                    } else {
                        (&mut st.available_titles, &mut st.available_levels)
                    };
                    titles.push(q.title.clone());
                    levels.push(q.level);
                }
            }
            QuestView::Detail(d) => {
                st.panel = QuestPanel::Detail;
                st.quest_text = text(&d.details);
                // `0x500dc0`: an empty objective stays empty (`0x500e2d`).
                st.objectives = if d.objectives.is_empty() {
                    String::new()
                } else {
                    expand(&d.objectives)
                };
                self.offer(
                    &d.title,
                    &d.choices,
                    &d.rewards,
                    d.money,
                    d.reward_spell,
                    &title,
                );
            }
            QuestView::Progress(p) => {
                st.panel = QuestPanel::Progress;
                st.progress_text = text(&p.request_text);
                // `0x501070`: the required rows alone, the title, the flag and the wanted money.
                st.title = title(&p.title);
                st.completable = p.is_complete;
                st.required_money = p.required_money;
                self.required = p.required_items.clone();
            }
            QuestView::Reward(o) => {
                st.panel = QuestPanel::Reward;
                st.reward_text = text(&o.offer_text);
                self.offer(
                    &o.title,
                    &o.choices,
                    &o.rewards,
                    o.money,
                    o.reward_spell,
                    &title,
                );
            }
        }
    }

    /// `0x500ef0`: every row cleared (`0x500f04`), the choices and rewards, the title, the money
    /// split by its sign (`0x501022`-`0x50103b`) and the spell (`0x50104a`).
    fn offer(
        &mut self,
        t: &str,
        choices: &[QuestRewardItem],
        rewards: &[QuestRewardItem],
        money: i32,
        spell: u32,
        title: &dyn Fn(&str) -> String,
    ) {
        self.state.title = title(t);
        self.choices = choices.to_vec();
        self.rewards = rewards.to_vec();
        self.required.clear();
        (self.state.reward_money, self.state.required_money) = if money < 0 {
            (0, money.unsigned_abs())
        } else {
            (money as u32, 0)
        };
        self.reward_spell = spell;
    }

    /// `0x500af0`'s zeroes.
    fn world_enter(&mut self) {
        *self = Self {
            state: QuestState {
                panel: QuestPanel::Greeting,
                reward_money: self.state.reward_money,
                ..QuestState::default()
            },
            reward_spell: self.reward_spell,
            ..Self::default()
        };
    }
}

/// The greeting's pools, the available quests (`0xbdfe60`, its count `0xbe0834`) with each row's
/// one-click flag, and the active ones (`0xbde690`, `0xbe0838`): 32 rows each, cleared whole and
/// refilled by a greeting (`0x500c41`, `0x500e40`, `0x500e90`) and zeroed at world enter
/// (`0x500b21`), so they outlive the greeting panel and the window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct QuestPools {
    pub(crate) available: Vec<(u32, bool)>,
    pub(crate) active: Vec<u32>,
}

impl QuestPools {
    /// The rows each pool holds.
    pub(crate) const ROWS: usize = 32;

    /// A greeting's rows: active for icon 3 or 4, else available, one-click for icon 0
    /// (`0x5dbbfe`-`0x5dbc13`).
    fn of(list: &QuestGiverList) -> Self {
        let mut pools = Self::default();
        for q in &list.quests {
            if row_is_active(q.icon) {
                pools.active.push(q.quest_id);
            } else {
                pools.available.push((q.quest_id, row_is_one_click(q.icon)));
            }
        }
        pools
    }
}

impl QuestGiver {
    pub(crate) fn latch_epoch(&self) -> u32 {
        self.latch_refreshes
    }
    pub(crate) fn refresh_latch(&mut self) {
        self.latch_refreshes = self.latch_refreshes.wrapping_add(1);
    }
    /// Open (or replace) the window with a fresh wire view for `npc`, its texts unexpanded.
    pub(crate) fn open(&mut self, npc: u64, view: QuestView) {
        self.open_expanded(npc, view, &|t| t.to_string());
    }

    /// Open (or replace) the window with a fresh wire view for `npc`, its texts through `expand`.
    /// Answers whether the reward panel owes the quest-list-complete chime: the setter compares
    /// the quest id with the last panel's before storing it (`0x500d36`-`0x500d3c`).
    pub(super) fn open_expanded(
        &mut self,
        npc: u64,
        view: QuestView,
        expand: &dyn Fn(&str) -> String,
    ) -> bool {
        let chime = matches!(&view, QuestView::Reward(o) if o.quest_id == self.cells.quest);
        if let QuestView::Greeting(list) = &view {
            self.pools = QuestPools::of(list);
        }
        self.cells.write(&view, expand);
        self.npc = Some(npc);
        self.view = Some(view);
        // `0x500bd0` clears the already-acted latch (`0x500d91`) and the chosen reward
        // (`0x500d8c`) on every panel publish.
        self.acted = false;
        self.chosen_reward = 0;
        chime
    }

    /// Whether the cell `[0xbe0810]` holds a source.
    #[allow(dead_code)]
    pub(crate) fn is_open(&self) -> bool {
        self.npc.is_some()
    }

    /// The one-shot turn-in fanfare, which the reference plays from the packet, not from Lua.
    pub(crate) fn take_completed_fanfare(&mut self) -> bool {
        std::mem::take(&mut self.completed_fanfare)
    }

    /// Zero the cell first; panels and pools stay after closing (0x501201).
    pub(crate) fn clear(&mut self) {
        self.npc = None;
    }
    pub(crate) fn clear_session(&mut self) {
        self.npc = None;
        self.close_on_cancel = 0;
        self.acted = false;
        self.chosen_reward = 0;
        self.view = None;
        self.pools = QuestPools::default();
        self.cells.world_enter();
        self.completed_fanfare = false;
    }
    /// 0x500af0 resets at worldport/reload; the last confirm remains.
    pub(crate) fn world_enter(&mut self) {
        self.close_on_cancel = 0;
        self.chosen_reward = 0;
        self.pools = QuestPools::default();
        self.view = None;
        self.cells.world_enter();
    }
}
pub(crate) fn questgiver_invalid_key(reason: u32) -> &'static str {
    match reason {
        1 => "ERR_QUEST_FAILED_LOW_LEVEL",         // msgId 142
        6 => "ERR_QUEST_FAILED_WRONG_RACE",        // msgId 144
        12 => "ERR_QUEST_ONLY_ONE_TIMED",          // msgId 146
        13 => "ERR_QUEST_ALREADY_ON",              // msgId 148
        20 => "ERR_QUEST_FAILED_MISSING_ITEMS",    // msgId 143
        22 => "ERR_QUEST_FAILED_NOT_ENOUGH_MONEY", // msgId 145
        _ => "ERR_QUEST_NEED_PREREQS",             // msgId 147, the default
    }
}

/// Source failed-reason message table.
pub(crate) fn questgiver_failed_key(reason: u32) -> &'static str {
    match reason {
        4 | 50 => "ERR_QUEST_FAILED_BAG_FULL_S",
        17 => "ERR_QUEST_FAILED_MAX_COUNT_S",
        _ => "ERR_QUEST_FAILED_S",
    }
}

pub(crate) fn row_is_active(icon: u32) -> bool {
    matches!(icon, 3 | 4)
}

/// An available row with icon 0 is one-click: its select sends `COMPLETE_QUEST`, not
/// `QUERY_QUEST` (`0x5dbc13` stores the flag, `0x5012db` reads it). vmangos never sends icon 0 on
/// this packet.
pub(crate) fn row_is_one_click(icon: u32) -> bool {
    icon == 0
}

fn resolve_item(
    it: &QuestRewardItem,
    items: &CastingInventory,
    icons: Option<&benilla_formats::ItemDisplayCatalog>,
    ask: Ask<'_>,
) -> QuestItemView {
    let template = items.template(it.item_id, 0, ask);
    let name = template.map(|t| t.name.clone());
    // The template's quality (`+0x1c`) for an item with an inventory type (`+0x2c`), else -1
    // (`0x5017fa`).
    let quality = template.map_or(0, |t| {
        if t.inventory_type != 0 {
            t.quality as i32
        } else {
            -1
        }
    });
    let texture = icons
        .and_then(|i| i.get(it.display_id))
        .and_then(|d| d.icon.clone());
    // `GetQuestItemLink`'s payload; `None` until the template gives the name and quality.
    let link =
        template.map(|t| super::inventory::item_link_full(it.item_id, 0, 0, 0, &t.name, t.quality));
    QuestItemView {
        name,
        texture,
        count: it.count,
        quality,
        item_id: it.item_id,
        link,
    }
}

pub(super) fn resolve_items(
    src: &[QuestRewardItem],
    items: &CastingInventory,
    icons: Option<&benilla_formats::ItemDisplayCatalog>,
    ask: Ask<'_>,
) -> Vec<QuestItemView> {
    src.iter()
        .map(|it| resolve_item(it, items, icons, ask))
        .collect()
}

pub(crate) fn reward_spell_view(
    spell_id: u32,
    spells: Option<&Spells>,
) -> Option<QuestRewardSpell> {
    if spell_id == 0 {
        return None;
    }
    let d = spells.and_then(|s| s.catalog.get(spell_id));
    Some(QuestRewardSpell {
        spell_id,
        name: d.map(|d| d.name.clone()),
        texture: d.and_then(|d| d.icon.clone()),
        // `isTradeskillSpell`: `Spell.dbc` col 6 `Attributes` bit `0x20` (`0x501e59`).
        tradeskill: d.is_some_and(|d| d.attributes & 0x20 != 0),
    })
}

/// A panel's event, which its setter fires at its end (`0x500ee0`, `0x50105d`, `0x501120`).
pub(super) fn panel_event(panel: QuestPanel) -> &'static str {
    match panel {
        QuestPanel::Greeting => "QUEST_GREETING",
        QuestPanel::Detail => "QUEST_DETAIL",
        QuestPanel::Progress => "QUEST_PROGRESS",
        QuestPanel::Reward => "QUEST_COMPLETE",
    }
}

/// The leg of `DeclineQuest()`'s core `0x5013f0` a source takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeclineLeg {
    /// The already-acted latch is set (`0x5013fe`) or the source does not resolve (`0x50142c`).
    Nothing,
    /// The teardown `0x501130(0,1)` (`0x5014aa`): declines to a sharer, closes the window.
    Teardown,
    /// A gossip-flagged unit (`0x50143b`-`0x501474`): `CMSG_GOSSIP_HELLO`; the window stays.
    GossipHello,
    /// A plain unit (`0x5014e4`-`0x501526`): `CMSG_QUESTGIVER_HELLO`; the window stays.
    QuestgiverHello,
}

/// `DeclineQuest`'s fork (`0x5013f0`, called by its binding `0x501d30`) on the source's type mask
/// and NPC flags, `None` when it is not in view; the re-open legs leave the window up. In order:
///
/// 1. the already-acted latch set (`0x5013fe`), or the source unresolved (`0x50142c`): nothing;
/// 2. a unit with the gossip NPC flag, and the active player (`0x50143b`-`0x50146b`):
///    `CMSG_GOSSIP_HELLO`, whatever `0xbe0824` says;
/// 3. an item, a player, or a non-zero `0xbe0824` (`0x501496`-`0x5014a2`): the teardown
///    `0x501130(0,1)`;
/// 4. a GameObject (`0x5014bf`): its interact virtual `[vtbl+0x60]` (`0x5014d0`), whose override
///    is untraced, so it takes the teardown here;
/// 5. anything else: `CMSG_QUESTGIVER_HELLO` (`0x501526`).
fn decline_leg(
    acted: bool,
    close_on_cancel: u32,
    source: Option<(u32, u32)>,
    player: bool,
) -> DeclineLeg {
    // `TYPEMASK_ITEM`, `_UNIT`, `_PLAYER` and `_GAMEOBJECT`.
    const ITEM: u32 = 0x2;
    const UNIT: u32 = 0x8;
    const PLAYER: u32 = 0x10;
    const GAMEOBJECT: u32 = 0x20;
    if acted {
        return DeclineLeg::Nothing;
    }
    let Some((mask, flags)) = source else {
        return DeclineLeg::Nothing;
    };
    if mask & UNIT != 0 && flags & 1 != 0 && player {
        return DeclineLeg::GossipHello;
    }
    if mask & (ITEM | PLAYER) != 0 || close_on_cancel != 0 || mask & GAMEOBJECT != 0 {
        return DeclineLeg::Teardown;
    }
    DeclineLeg::QuestgiverHello
}
