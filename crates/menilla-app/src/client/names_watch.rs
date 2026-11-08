//! Source display-record latch and name lookups at object-notify places.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! This is `HeldDisplay` metadata, not the rendered model's publication cache.
//! Released objects retain the row they resolved even while their render roots
//! are absent. Descriptors and poses remain exclusively in `ObjectWorld`.
use std::collections::HashMap;

use benilla_formats::CreatureCatalog;
use benilla_protocol::{ObjectFields, field, messages::ObjectType};
use crossbeam_channel::Sender;
use menilla_session::{ClientCommand, world::ObjectNotice, world::ObjectWorld};

use super::{
    names::{NameCache, NameDebt, name_update},
    query_cache::Ask,
};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct NamesWatch {
    held: HashMap<u64, Option<u32>>,
}

impl NamesWatch {
    pub(crate) fn held_record(&self, guid: u64) -> Option<u32> {
        self.held.get(&guid).copied().flatten()
    }
    /// Whole-world object teardown; ordinary out-of-range release keeps rows.
    pub(crate) fn clear(&mut self) {
        self.held.clear();
    }

    /// Synchronous queries run here; returned notices join the current packet's
    /// NoticeLane at this exact place, and must not be replayed after the frame.
    pub(crate) fn notice(
        &mut self,
        notice: &ObjectNotice,
        objects: &ObjectWorld,
        names: &NameCache,
        creatures: Option<&CreatureCatalog>,
        commands: &Sender<ClientCommand>,
    ) -> Vec<NameDebt> {
        match *notice {
            ObjectNotice::Destroyed(guid) => {
                self.held.remove(&guid);
            }
            ObjectNotice::CreateHook(guid) => {
                if let Some(record) = objects
                    .object(guid)
                    .filter(|record| record.fields.created_as().is_some_and(is_unit))
                {
                    let row = creatures.and_then(|c| c.records_row(unit_display(&record.fields)));
                    self.held.insert(guid, row);
                    // The pinned create helper stamps records first, then asks
                    // player/pet name before the display's creature record.
                    names.lookup_fields(guid, &record.fields, commands);
                }
            }
            ObjectNotice::DisplayWatch(guid) | ObjectNotice::ReactivatedEnd(guid) => {
                if let Some(record) = objects
                    .object(guid)
                    .filter(|record| record.fields.created_as().is_some_and(is_unit))
                {
                    self.display_changed(guid, &record.fields, names, creatures, commands);
                }
            }
            ObjectNotice::Field {
                guid, kind, index, ..
            } if is_unit(kind) => {
                let Some(record) = objects.object(guid) else {
                    return Vec::new();
                };
                // These are type watchers, not the field-event bridge. Source
                // notify retains them while a reactivated unit is unbridged.
                if index == field::FIELD_OBJECT_ENTRY
                    && names
                        .resolve_creature(
                            record.fields.object_entry().unwrap_or(0),
                            guid,
                            Ask::Event(commands),
                        )
                        .is_some()
                {
                    return name_update(guid).into();
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// Read the already-held source records word before notice() commits its
    /// replacement. FX shares this decision; it owns no duplicate display latch.
    pub(crate) fn display_rebuild_owner(
        &self,
        notice: &ObjectNotice,
        objects: &ObjectWorld,
        creatures: Option<&CreatureCatalog>,
    ) -> Option<(u64, u64)> {
        let guid = match notice {
            ObjectNotice::DisplayWatch(g) | ObjectNotice::ReactivatedEnd(g) => *g,
            _ => return None,
        };
        let record = objects
            .object(guid)
            .filter(|r| r.fields.created_as().is_some_and(is_unit))?;
        let was = self.held.get(&guid).copied().flatten()?;
        creatures?
            .display_records_differ(unit_display(&record.fields), was)
            .then_some((guid, record.allocation))
    }
    fn display_changed(
        &mut self,
        guid: u64,
        fields: &ObjectFields,
        names: &NameCache,
        creatures: Option<&CreatureCatalog>,
        commands: &Sender<ClientCommand>,
    ) {
        let Some(creatures) = creatures else {
            return;
        };
        let Some(held) = self.held.get_mut(&guid) else {
            return;
        };
        let Some(was) = *held else {
            return;
        };
        let display = unit_display(fields);
        if !creatures.display_records_differ(display, was) {
            return;
        }
        *held = creatures.records_row(display);
        names.ask_creature_record(guid, fields, commands);
    }
}

fn is_unit(kind: ObjectType) -> bool {
    matches!(kind, ObjectType::Unit | ObjectType::Player)
}

fn unit_display(fields: &ObjectFields) -> u32 {
    fields.unit_displayid().map_or(0, |id| id as u32)
}
