//! Source quest-update packet kernels. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{QuestEvent, QuestLog, Toast, ToastLine};
use benilla_protocol::messages::QuestTemplate;
const GO_OBJECTIVE_BIT: u32 = 0x8000_0000;
use super::super::{
    casting_inventory::{count_of, CastingInventory, InventoryScope},
    gameobjects::GameObjectTemplates,
    names::NameCache,
    query_cache::Ask,
};
use benilla_protocol::{
    messages::{quest_slot_state, PLAYER_QUEST_LOG_SLOTS},
    ObjectFields, SessionEvent,
};
use benilla_ui::script::UiScript;
use crossbeam_channel::Sender;
use menilla_session::{world::ObjectWorld, ClientCommand};

/// Only borrowed authoritative descriptors/templates; no inventory or quest-slot copy.
pub(crate) struct ItemBook<'a> {
    pub(crate) objects: &'a ObjectWorld,
    pub(crate) items: &'a CastingInventory,
    pub(crate) commands: &'a Sender<ClientCommand>,
}
impl ItemBook<'_> {
    fn store(&self) -> Option<&ObjectFields> {
        self.objects
            .object(self.objects.active_player()?)
            .map(|o| &o.fields)
    }
    fn held(&self, entry: u32) -> u32 {
        self.store().map_or(0, |p| {
            count_of(p, self.objects, entry, InventoryScope::QUEST_ITEMS)
        })
    }
    fn name(&self, entry: u32) -> Option<String> {
        self.items
            .template(entry, 0, Ask::Read)
            .map(|i| i.name.clone())
    }
}
impl QuestLog {
    /// Source item-add / merchant bought walk. The packet precedes the item's descriptor create.
    pub(crate) fn on_item_bought(
        &mut self,
        book: &ItemBook<'_>,
        script: Option<&UiScript>,
        item: u32,
        count: u32,
    ) {
        let Some(store) = book.store() else {
            return;
        };
        for slot in 0..PLAYER_QUEST_LOG_SLOTS {
            let Some(quest_id) = store
                .player_quest_log(slot)
                .map(|s| s.quest_id)
                .filter(|&id| (id as i32) > 0)
                .filter(|&id| !script.is_some_and(|s| s.quest_log_latched(id)))
            else {
                continue;
            };
            let Some(template) = self.template(quest_id, Ask::Event(book.commands)) else {
                if !self.template_answered_unknown(quest_id) {
                    self.deferred_item_adds.push((quest_id, item, count));
                }
                continue;
            };
            match item_added_to_quest(
                template,
                item,
                count,
                || book.held(item),
                || book.name(item),
            ) {
                ItemAdd::NotNeeded => {}
                ItemAdd::Silent => return,
                ItemAdd::Toast(toast) => {
                    self.ready(QuestEvent::Toast(toast));
                    return;
                }
            }
        }
    }
    pub(crate) fn event(
        &mut self,
        event: &SessionEvent,
        book: &ItemBook<'_>,
        names: &NameCache,
        gameobjects: &mut GameObjectTemplates,
        script: Option<&UiScript>,
    ) -> bool {
        match event {
            SessionEvent::QuestTemplate(t) => {
                let id = t.quest_id;
                let refused = t.title.is_empty();
                self.insert_template((**t).clone());
                self.ready(if refused {
                    QuestEvent::Refused(id)
                } else {
                    QuestEvent::Landed(id)
                });
                let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.deferred_item_adds)
                    .into_iter()
                    .partition(|&(q, _, _)| q == id);
                self.deferred_item_adds = rest;
                for (_, item, count) in mine.into_iter().filter(|_| !refused) {
                    if let ItemAdd::Toast(toast) =
                        item_added_to_quest(t, item, count, || book.held(item), || book.name(item))
                    {
                        self.ready(QuestEvent::Toast(toast));
                    }
                }
            }
            SessionEvent::QuestObjectiveItem { item_id, count } => {
                self.on_item_bought(book, script, *item_id, *count)
            }
            SessionEvent::QuestObjectiveKill {
                quest_id,
                entry,
                count,
                required,
            } => {
                if self.done(book.store(), script, *quest_id) {
                    return true;
                }
                let Some(t) = self.template(*quest_id, Ask::Read) else {
                    return true;
                };
                if let Some(line) = kill_line(
                    t,
                    *entry,
                    *count,
                    *required,
                    |go| gameobjects.name(go).map(str::to_owned),
                    |creature| {
                        names
                            .resolve_creature(creature, 0, Ask::Read)
                            .map(str::to_owned)
                    },
                ) {
                    self.ready(QuestEvent::Toast(Toast {
                        quest_id: *quest_id,
                        line,
                    }));
                }
            }
            SessionEvent::QuestObjectivesComplete { quest_id } => {
                if self.done(book.store(), script, *quest_id) {
                    return true;
                }
                if let Some(t) = self.template(*quest_id, Ask::Read) {
                    let text = t.end_text.clone();
                    self.ready(QuestEvent::Toast(Toast {
                        quest_id: *quest_id,
                        line: ToastLine::Complete(text),
                    }));
                }
            }
            SessionEvent::CreatureName { entry, name, .. } => {
                self.creature_answered(*entry, name.is_some())
            }
            SessionEvent::GameObjectInfo { entry, .. } => {
                if gameobjects.take_quest_wait(*entry) {
                    self.ready(QuestEvent::Named);
                }
            }
            SessionEvent::GameObjectUnknown { entry } => {
                gameobjects.take_quest_wait(*entry);
            }
            SessionEvent::ServerUnixTime { unix_time } => {
                self.clock.sample(*unix_time);
                self.note_clock_synced();
            }
            SessionEvent::Disconnected { .. } => self.clear_session(),
            _ => return false,
        }
        true
    }
    fn done(&self, store: Option<&ObjectFields>, script: Option<&UiScript>, id: u32) -> bool {
        script.is_some_and(|s| s.quest_log_latched(id))
            || store.is_some_and(|p| {
                (0..PLAYER_QUEST_LOG_SLOTS)
                    .filter_map(|slot| p.player_quest_log(slot))
                    .any(|s| s.quest_id == id && s.state & quest_slot_state::FAIL != 0)
            })
    }
}
/// What `0x5dd060` makes of one log quest for an added item.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ItemAdd {
    /// The quest does not need the item: the walk goes on to the next quest.
    NotNeeded,
    /// The quest needs it and shows nothing, the item record uncached or the need already met:
    /// the walk ends.
    Silent,
    /// The walk ends on this toast.
    Toast(Toast),
}

/// `0x5dd060(record, item, count)` for one log quest: the quest's four required item ids
/// (`+0x14bc`) are searched for `item_id`; the item's record (`0x55ba30`) must be cached and the
/// count held (`0x622130`, mask 8) below the need (`+0x14cc + 4·i`); the toast shows the held count
/// plus the added one, capped at the need. `held` and `name` are read in that order only once the
/// quest needs the item.
pub(super) fn item_added_to_quest(
    template: &QuestTemplate,
    item_id: u32,
    count: u32,
    held: impl FnOnce() -> u32,
    name: impl FnOnce() -> Option<String>,
) -> ItemAdd {
    let Some(need) = template
        .objectives
        .iter()
        .find(|o| o.item_id == item_id)
        .map(|o| o.item_count)
    else {
        return ItemAdd::NotNeeded;
    };
    let Some(name) = name() else {
        return ItemAdd::Silent;
    };
    let held = held();
    if held >= need {
        return ItemAdd::Silent;
    }
    ItemAdd::Toast(Toast {
        quest_id: template.quest_id,
        line: ToastLine::Count {
            key: "ERR_QUEST_ADD_ITEM_SII",
            name,
            cur: held.saturating_add(count).min(need),
            need,
        },
    })
}

/// `SMSG_QUESTUPDATE_ADD_KILL`'s line (`0x5e5d61`): an objective whose id is the packet's and
/// whose override text is set names it under `ERR_QUEST_ADD_FOUND_SII` (`0x5e5db0`-`0x5e5e2a`);
/// else a GameObject's cached name (`jns`, `0x5e5dcf`) takes the same key and a creature's
/// `ERR_QUEST_ADD_KILL_SII` (`0x5e5e5b`). Both caches are read without a callback, so a miss
/// shows nothing; the count and the need are the packet's.
pub(super) fn kill_line(
    template: &QuestTemplate,
    entry: u32,
    count: u32,
    need: u32,
    go_name: impl FnOnce(u32) -> Option<String>,
    creature_name: impl FnOnce(u32) -> Option<String>,
) -> Option<ToastLine> {
    let (key, name) = match template
        .objectives
        .iter()
        .find(|o| o.creature_or_go == entry && !o.text.is_empty())
    {
        Some(o) => ("ERR_QUEST_ADD_FOUND_SII", o.text.clone()),
        None if entry & GO_OBJECTIVE_BIT != 0 => (
            "ERR_QUEST_ADD_FOUND_SII",
            go_name(entry & !GO_OBJECTIVE_BIT)?,
        ),
        None => ("ERR_QUEST_ADD_KILL_SII", creature_name(entry)?),
    };
    Some(ToastLine::Count {
        key,
        name,
        cur: count,
        need,
    })
}
