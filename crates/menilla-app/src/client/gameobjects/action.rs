//! Source lock sender verdicts over borrowed canonical descriptors.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::lock;
use crate::client::{
    casting_inventory::walk::{find_item, ItemSearch},
    host::SharedState,
    item_use::ItemUse,
    query_cache::Ask,
    ClientCatalogs,
};
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FillArg {
    S(String),
    D(i64),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LockError {
    pub(crate) key: &'static str,
    pub(crate) args: Vec<FillArg>,
}
impl LockError {
    pub(crate) fn key(key: &'static str) -> Self {
        Self { key, args: vec![] }
    }
    fn s(key: &'static str, s: impl Into<String>) -> Self {
        Self {
            key,
            args: vec![FillArg::S(s.into())],
        }
    }
    fn args(key: &'static str, args: Vec<FillArg>) -> Self {
        Self { key, args }
    }
}
enum KeyFact {
    Named(String),
    Unknown,
}
pub(crate) enum GoAction {
    Use,
    OpenLock(u32),
    OpenByKey(ItemUse),
    Refuse(Option<LockError>),
}
pub(crate) fn resolve_go_action(
    s: &SharedState,
    c: &ClientCatalogs,
    guid: u64,
    fields: &benilla_protocol::ObjectFields,
    state: u32,
) -> GoAction {
    let Some(tmpl) = s.gameobjects.of(fields) else {
        return GoAction::Use;
    };
    let Some(slots) = c
        .inventory
        .locks
        .as_ref()
        .and_then(|l| l.slots(tmpl.lock_id))
        .filter(|_| tmpl.lock_id != 0)
    else {
        return GoAction::Use;
    };
    let me = s
        .objects
        .active_player()
        .and_then(|g| s.objects.object(g))
        .map(|r| &r.fields);
    let facts = lock::go_facts(Some((fields, state)));
    let mut matched = None;
    let outcome = lock::resolve_lock(
        slots,
        &s.action_state.book.openers,
        c.spells.as_ref(),
        c.skill_lines.as_ref(),
        me,
        &s.objects,
        facts,
        &mut matched,
    );
    let key_entry = match outcome {
        lock::LockOutcome::Unlocked => return GoAction::Use,
        lock::LockOutcome::OpenBySpell(id) => return GoAction::OpenLock(id),
        lock::LockOutcome::OpenByKey(e) => e,
        lock::LockOutcome::Unmet => {
            let slot0 = slots[0];
            let key = if slot0.key_type == benilla_formats::LOCK_KEY_ITEM {
                s.casting_items
                    .template(slot0.index, 0, Ask::Event(&s.commands))
                    .map_or(KeyFact::Unknown, |i| KeyFact::Named(i.name.clone()))
            } else {
                KeyFact::Unknown
            };
            return GoAction::Refuse(route_lock_refusal(
                &slot0,
                matched.is_some(),
                facts.flag_locked,
                fields.gameobject_type_id(),
                facts.level,
                c.inventory
                    .lock_types
                    .as_ref()
                    .and_then(|t| t.name(slot0.index)),
                key,
            ));
        }
    };
    let Some((bag_index, slot, key_guid)) =
        me.and_then(|m| find_item(m, &s.objects, key_entry, ItemSearch::default()))
    else {
        return GoAction::Refuse(None);
    };
    let Some(tmpl) = s
        .casting_items
        .template(key_entry, 0, Ask::Event(&s.commands))
    else {
        return GoAction::Refuse(None);
    };
    let Some(spell_index) = tmpl.use_spell_index() else {
        return GoAction::Refuse(None);
    };
    GoAction::OpenByKey(ItemUse {
        guid: Some(key_guid),
        start_quest: tmpl.start_quest,
        bag_index,
        slot,
        entry: key_entry,
        spell_index,
        use_spell: tmpl.use_spell.as_ref().map(|u| u.spell_id),
        on_object: Some(guid),
        is_charter: tmpl.flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0,
    })
}
fn route_lock_refusal(
    slot0: &benilla_formats::LockSlot,
    opener_known: bool,
    flag_locked: bool,
    go_type: i32,
    go_level: u32,
    lock_type_name: Option<&str>,
    key: KeyFact,
) -> Option<LockError> {
    use self::{FillArg, LockError as UiError};
    if flag_locked {
        return Some(UiError::key(match go_type {
            0 => "ERR_DOOR_LOCKED",
            1 => "ERR_BUTTON_LOCKED",
            _ => "ERR_USE_LOCKED",
        }));
    }
    match slot0.key_type {
        benilla_formats::LOCK_KEY_ITEM => match key {
            KeyFact::Unknown => None,
            KeyFact::Named(name) => Some(UiError::s("ERR_USE_LOCKED_WITH_ITEM_S", name)),
        },
        benilla_formats::LOCK_KEY_SKILL => {
            let name = lock_type_name.unwrap_or("UNKNOWN").to_string();
            if opener_known {
                let required = lock::required_skill(slot0, go_level).max(0) as u32;
                // String-then-Integer, the template's own order.
                Some(UiError::args(
                    "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI",
                    vec![FillArg::S(name), FillArg::D(i64::from(required))],
                ))
            } else {
                Some(UiError::s("ERR_USE_LOCKED_WITH_SPELL_S", name))
            }
        }
        _ => Some(UiError::key("ERR_USE_CANT_OPEN")),
    }
}
