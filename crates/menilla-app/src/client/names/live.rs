//! Pinned names/live.rs's two live query families without ECS resource wrappers.
//! The cache and canonical object are read at the query, not copied into a unit
//! snapshot. Word/form catalogs are actual source data supplied by the app.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{creature_type::CreatureTypeSources, gated_rank, NameCache};
use crate::client::query_cache::Ask;
use benilla_formats::{CreatureTypeTable, ShapeshiftForm};
use benilla_ui::script::{live::LiveAsk, PlayerNameQuery, UnitRecord, UnitRecordQuery};
use menilla_session::world::ObjectWorld;
use std::collections::HashMap;

pub(crate) fn record(
    guid: u64,
    names: &NameCache,
    objects: &ObjectWorld,
    forms: Option<&HashMap<u32, ShapeshiftForm>>,
    words: Option<&CreatureTypeTable>,
) -> Option<UnitRecord> {
    let object = objects.object(guid).filter(|object| object.is_unit())?;
    let fields = &object.fields;
    let types = CreatureTypeSources {
        names: Some(names),
        forms,
        words,
    };
    let creature_type = types.word(types.of(fields)).map(str::to_owned);
    if benilla_protocol::guid::is_player(guid) {
        return Some(UnitRecord {
            creature_type,
            ..Default::default()
        });
    }
    let template = fields
        .object_entry()
        .filter(|&entry| entry != 0)
        .and_then(|entry| names.creature_record(entry));
    Some(UnitRecord {
        creature_type,
        rank: gated_rank(template, Some(fields)),
        civilian: template.is_some_and(|record| record.civilian),
    })
}

/// PlayerNameQuery reads only, including an authoritative Some(None) miss;
/// UnitRecordQuery declines when the manager holds no unit under the guid.
/// An absent optional catalog retains its original source absent-resource path.
pub(crate) fn answer_live(
    ask: &mut LiveAsk<'_>,
    names: &NameCache,
    objects: &ObjectWorld,
    forms: Option<&HashMap<u32, ShapeshiftForm>>,
    words: Option<&CreatureTypeTable>,
) -> bool {
    ask.answer(|q: &PlayerNameQuery| Some(names.resolve_player(q.0, Ask::Read).map(str::to_owned)))
        || ask.answer(|q: &UnitRecordQuery| record(q.0, names, objects, forms, words))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::names::tests::{creature, hold, player};
    use benilla_ui::script::{live, CallHost, CallTail, ScriptCall, UiScript};

    struct Host {
        names: NameCache,
        objects: ObjectWorld,
        words: CreatureTypeTable,
    }
    impl CallHost for Host {
        fn apply(&mut self, _: &mut UiScript, _: ScriptCall) -> Option<CallTail> {
            None
        }
        fn read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
            answer_live(ask, &self.names, &self.objects, None, Some(&self.words))
        }
    }
    #[test]
    fn live_queries_read_new_records_and_release_without_a_snapshot_or_network_ask() {
        let mut host = Host {
            names: NameCache::default(),
            objects: ObjectWorld::default(),
            words: CreatureTypeTable::from_rows([(7, "Humanoid", 0)]),
        };
        let unit = 0xf130_0000_0000_0001;
        hold(&mut host.objects, unit, false, 299, 0);
        let mut script = UiScript::new().unwrap();
        let lua = script.lua().clone();
        script.hosted(&mut host, |_| {
            assert_eq!(live::ask(&lua, &PlayerNameQuery(0x42)), Some(None));
            let record = live::ask(&lua, &UnitRecordQuery(unit)).unwrap();
            assert_eq!(record.rank, 0);
            assert!(!record.civilian);
            assert_eq!(record.creature_type, None);
        });
        host.names
            .apply_event(&player(0x42, "Fresh"), &host.objects);
        host.names
            .apply_event(&creature(299, Some("Wolf")), &host.objects);
        script.hosted(&mut host, |_| {
            assert_eq!(
                live::ask(&lua, &PlayerNameQuery(0x42)),
                Some(Some("Fresh".into()))
            );
            let record = live::ask(&lua, &UnitRecordQuery(unit)).unwrap();
            assert_eq!(record.rank, 3);
            assert!(record.civilian);
            assert_eq!(record.creature_type.as_deref(), Some("Humanoid"));
        });
        host.objects
            .apply(&benilla_protocol::SessionEvent::ObjectsRemoved(vec![unit]));
        script.hosted(&mut host, |_| {
            assert_eq!(live::ask(&lua, &UnitRecordQuery(unit)), None);
            assert_eq!(
                live::ask(&lua, &PlayerNameQuery(0x42)),
                Some(Some("Fresh".into()))
            );
        });
    }
}
