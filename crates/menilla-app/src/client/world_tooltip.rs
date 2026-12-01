//! World tooltip callbacks and the object and corpse builders (0x52aa20, 0x52aef0).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    casting_inventory::InventoryWait,
    gameobjects::{animation, lock, MeetingStoneTemplate},
    names::NameCallback,
    query_cache::Ask,
    ClientHost,
};
use benilla_formats::{AreaTableCatalog, LockSlot, LOCK_KEY_ITEM, LOCK_KEY_SKILL};
use benilla_ui::script::{
    live::LiveAsk, CorpsePlateQuery, KeyedArg, ObjectPlate, ObjectPlateQuery, TooltipText,
    TooltipTint,
};
use menilla_world::ui::StockUi;

/// The notice looks up the held unit (`0x491a1a`), then RefreshTooltipForUnit checks
/// GameTooltip's remembered GUID, including when the tooltip was set by a unit frame.
pub(super) fn refresh_unit_tooltip(ui: &mut StockUi<ClientHost>, guid: u64) {
    if ui
        .host
        .shared
        .borrow()
        .objects
        .object(guid)
        .is_some_and(|object| object.is_unit())
    {
        ui.script
            .hosted(&mut ui.host, |script| script.tooltip_unit_refresh(guid));
    }
}

impl ClientHost {
    pub(super) fn world_plate_read(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|q: &ObjectPlateQuery| Some(self.object_plate(q.0)))
            || ask.answer(|q: &CorpsePlateQuery| Some(self.corpse_plate(q.0)))
    }

    /// BuildCorpse keeps the corpse GUID while its owner's name is pending.
    fn corpse_plate(&self, guid: u64) -> Option<Option<String>> {
        let shared = self.shared.borrow();
        let corpse = shared.objects.object(guid)?;
        if corpse.fields.object_type_mask().unwrap_or(0) & 0x80 == 0 {
            return None;
        }
        let Some(owner) = corpse.fields.corpse_owner() else {
            return Some(None);
        };
        let name = shared
            .names
            .resolve_player(owner, Ask::New(&shared.commands));
        if name.is_none() {
            shared
                .names
                .wait_for_player(owner, NameCallback::CorpsePlate);
        }
        Some(name.map(str::to_owned))
    }

    fn object_plate(&self, guid: u64) -> Option<ObjectPlate> {
        let shared = self.shared.borrow();
        let object = shared.objects.object(guid)?;
        let fields = &object.fields;
        if fields.object_type_mask().unwrap_or(0) & 0x20 == 0 {
            return None;
        }
        let template = shared.gameobjects.of(fields);
        let mut plate = ObjectPlate {
            name: template.map(|t| t.name.clone()).unwrap_or_default(),
            lines: Vec::new(),
        };
        if let Some(stone) = template.and_then(|t| t.meeting_stone) {
            meeting_stone_lines(&mut plate, stone, &self.catalogs.areas);
        }

        let slots = template
            .and_then(|t| (t.lock_id != 0).then_some(t.lock_id))
            .and_then(|id| self.catalogs.inventory.locks.as_ref()?.slots(id));
        let state = animation::resolved(&shared, guid, object).state;
        let facts = lock::go_facts(Some((fields, state)));
        let mut matched = None;
        let outcome = slots.map(|slots| {
            let player = shared
                .objects
                .active_player()
                .and_then(|g| shared.objects.object(g));
            lock::resolve_lock(
                slots,
                &shared.action_state.book.openers,
                self.catalogs.spells.as_ref(),
                self.catalogs.skill_lines.as_ref(),
                player.map(|p| &p.fields),
                &shared.objects,
                facts,
                &mut matched,
            )
        });
        if facts.flag_locked {
            // 0x52ab03: without a lock record the descriptor alone supplies a green Locked line.
            let tint = match (outcome, matched) {
                (Some(lock::LockOutcome::Unmet), _) => TooltipTint::Red,
                (Some(lock::LockOutcome::OpenBySpell(_)), Some(m)) => skill_tint(m),
                _ => TooltipTint::LockOpen,
            };
            plate
                .lines
                .push((TooltipText::keyed("LOCKED", vec![]), tint));
        }
        // The resolver scans all eight slots, but only slot zero can contribute a requirement line.
        if let Some(slot) = slots
            .map(|s| s[0])
            .filter(|s| s.available(state, facts.flag_locked))
        {
            let line = match slot.key_type {
                LOCK_KEY_ITEM => {
                    let items = &shared.casting_items;
                    if let Some(key) = items.template(slot.index, guid, Ask::New(&shared.commands))
                    {
                        Some((
                            TooltipText::keyed(
                                "LOCKED_WITH_ITEM",
                                vec![KeyedArg::S(key.name.clone())],
                            ),
                            TooltipTint::White,
                        ))
                    } else {
                        items.wait_once(slot.index, InventoryWait::LockKey);
                        None
                    }
                }
                LOCK_KEY_SKILL => self.skill_line(slot, matched, facts.flag_locked),
                _ => None,
            };
            plate.lines.extend(line);
        }
        Some(plate)
    }

    fn skill_line(
        &self,
        slot: LockSlot,
        matched: Option<lock::LockMatch>,
        flag_locked: bool,
    ) -> Option<(TooltipText, TooltipTint)> {
        let (key, tint) = match matched {
            Some(m) => ("LOCKED_WITH_SPELL_KNOWN", skill_tint(m)),
            None if flag_locked => return None,
            None => ("LOCKED_WITH_SPELL", TooltipTint::Red),
        };
        let name = self
            .catalogs
            .inventory
            .lock_types
            .as_ref()
            .and_then(|c| c.row_name(slot.index))
            .unwrap_or("UNKNOWN");
        Some((
            TooltipText::keyed(key, vec![KeyedArg::S(name.into())]),
            tint,
        ))
    }
}

fn skill_tint(m: lock::LockMatch) -> TooltipTint {
    TooltipTint::Skill {
        required: m.required,
        value: m.points,
    }
}

fn meeting_stone_lines(
    plate: &mut ObjectPlate,
    stone: MeetingStoneTemplate,
    areas: &AreaTableCatalog,
) {
    if let Some(name) = areas.name(stone.area) {
        plate.lines.push((name.into(), TooltipTint::Gold));
    }
    plate.lines.push((
        TooltipText::keyed(
            "MEETINGSTONE_LEVEL",
            vec![
                KeyedArg::D(i64::from(stone.min_level)),
                KeyedArg::D(i64::from(stone.max_level)),
            ],
        ),
        TooltipTint::Gold,
    ));
}
