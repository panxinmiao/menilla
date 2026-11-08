//! Adapted from pinned631. Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::query_cache::QueryCache;
use benilla_protocol::{ObjectFields, SessionEvent, messages::ObjectType};
use crossbeam_channel::Sender;
use log::debug;
use menilla_session::{ClientCommand, world::ObjectWorld};
pub(crate) mod action;
pub(crate) mod lock;
pub(crate) mod npc;
pub(crate) mod store;
pub(crate) mod strategy;
#[cfg(test)]
mod tests;
/// A cached GameObject template, as the interact routing and the hover tooltip need it.
#[derive(Clone)]
pub(crate) struct GoTemplate {
    /// The `Lock.dbc` id; `0` is no lock.
    pub(crate) lock_id: u32,
    /// The hover tooltip's first line.
    pub(crate) name: String,
    /// Mouseover eligibility for the two types that read a column: GENERIC(5) `data[1]`
    /// (`0x5f4830`) and CAPTURE_POINT(29) `data[19]` (`0x5f6d80`).
    pub(crate) highlight_column: bool,
    /// GENERIC(5) `data[0]` (`0x5f8630`, semantic `0x13`, which no other type has): the tooltip
    /// follows the cursor (`0x492a01`, SetOwner `0x52ffe0` at anchor state 6) or takes the default
    /// corner (`0x492a42`).
    /// Placement, not eligibility: a hoverable object can still be corner-seated.
    pub(crate) floating_tooltip: bool,
    /// MEETINGSTONE (type 23) only.
    pub(crate) meeting_stone: Option<MeetingStoneTemplate>,
    /// MO_TRANSPORT (type 15) only: the transport timetable's inputs.
    pub(crate) mo_transport: Option<MoTransport>,
    /// The 24 data dwords (`[rec+0x1c]`), read by semantic through [`GoTemplate::column`].
    data: [i32; 24],
}

impl GoTemplate {
    /// `0x5f8150(0x621b00(type, id))` for the object `go` of this template: the data column its
    /// own `GAMEOBJECT_TYPE_ID` names `id` by (`[go+0x110]+0x3c`, as `0x5f5900`, `0x5f5970` and
    /// `0x5f59a0` read it), 0 for a type without one (`0x5f8150` refuses the −1 as past 23).
    pub(crate) fn column(&self, go: &ObjectFields, id: GoColumn) -> i32 {
        u32::try_from(go.gameobject_type_id())
            .ok()
            .and_then(|t| data_column(t, id))
            .map_or(0, |c| self.data[c])
    }

    /// The first `PageText` id the reader opens on, the pageID column (`GetPageTextId 0x5f5900`):
    /// TEXT's `data[0]`, GOOBER's `data[7]`; 0 is nothing to read.
    pub(crate) fn page_id(&self, go: &ObjectFields) -> u32 {
        self.column(go, GoColumn::PageId).max(0) as u32
    }

    /// The `Languages.dbc` id its page text is written in, the language column (`0x4e37fc` →
    /// `0x5f5930`, `0x621b00` id `0x10`): TEXT's `data[1]`, GOOBER's `data[8]`; 0 for a type
    /// without one.
    pub(crate) fn language(&self, go: &ObjectFields) -> u32 {
        self.column(go, GoColumn::Language).max(0) as u32
    }

    /// The `PageTextMaterial.dbc` id, the pageMaterial column (`0x5f5950`), which the reader and
    /// `GetQuestBackgroundMaterial` paint on: QUESTGIVER's and TEXT's `data[2]`, GOOBER's
    /// `data[9]`; 0 for a type without one.
    pub(crate) fn page_material(&self, go: &ObjectFields) -> u32 {
        self.column(go, GoColumn::PageMaterial).max(0) as u32
    }
}

/// The data-column semantic ids benilla reads, by their names in the record table at `0x80c9fc`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GoColumn {
    /// `startOpen` (1).
    StartOpen,
    /// `autoClose` (3).
    AutoClose,
    /// `pageID` (0xf).
    PageId,
    /// `language` (0x10).
    Language,
    /// `pageMaterial` (0x11).
    PageMaterial,
    /// `noDamageImmune` (0x39).
    NoDamageImmune,
    /// `notInCombat` (0x3e).
    NotInCombat,
}

/// Whether the object's own type has an `id` column at all (`0x621b00` gives no −1).
pub(crate) fn has_column(go: &ObjectFields, id: GoColumn) -> bool {
    u32::try_from(go.gameobject_type_id())
        .ok()
        .and_then(|t| data_column(t, id))
        .is_some()
}

/// `0x621b00(type, id)` for the ids of [`GoColumn`]: the index of `id` in the type's id array
/// (`[0x80d7a4 + 20·type]`, counted by `[0x80d7a0 + 20·type]`), or `None` where the type has no
/// such column.
fn data_column(type_id: u32, id: GoColumn) -> Option<usize> {
    use GoColumn::*;
    match (type_id, id) {
        (0 | 1, StartOpen) => Some(0),
        (0 | 1, AutoClose) => Some(2),
        (0, NoDamageImmune) => Some(3),
        (1, NoDamageImmune) => Some(4),
        (2, PageMaterial) => Some(2),
        (2, NoDamageImmune) => Some(5),
        (3, NotInCombat) => Some(12),
        (6, AutoClose) => Some(6),
        (9, PageId) => Some(0),
        (9, Language) => Some(1),
        (9, PageMaterial) => Some(2),
        (10, AutoClose) => Some(3),
        (10, PageId) => Some(7),
        (10, Language) => Some(8),
        (10, PageMaterial) => Some(9),
        (10, NoDamageImmune) => Some(11),
        (12, AutoClose) => Some(5),
        (24, NoDamageImmune) => Some(5),
        (26, NoDamageImmune) => Some(3),
        (30, StartOpen) => Some(0),
        _ => None,
    }
}

/// A MEETINGSTONE template's slots, read through `0x621b00` keys `0x33` to `0x35` (vmangos
/// `GameObjectInfo::meetingstone`). The area feeds the type's highlightable slot `0x5f6990`, the
/// levels the use refusal `ERR_MEETING_STONE_INVALID_LEVEL`.
#[derive(Clone, Copy)]
pub(crate) struct MeetingStoneTemplate {
    /// `data[0]`.
    pub(crate) min_level: u32,
    /// `data[1]`.
    pub(crate) max_level: u32,
    /// `data[2]`, the `AreaTable` id the stone queues for.
    pub(crate) area: u32,
}

/// A MO_TRANSPORT template's path tuple (`gameobject_template.data0..2`).
#[derive(Clone, Copy)]
pub(crate) struct MoTransport {
    pub(crate) taxi_path_id: u32,
    /// `data[1]` and `data[2]` as the dwords the client makes floats (`0x5f4cc0`).
    pub(crate) move_speed: u32,
    pub(crate) accel_rate: u32,
}

/// Entry to template, asked once while in flight.
#[derive(Default)]
pub(crate) struct GameObjectTemplates {
    templates: QueryCache<u32, GoTemplate>,
    /// Source meeting-stone queued-area global, retained over enter/leave.
    pub(crate) queued_area: u32,
    /// The entries the quest log's leaderboard missed, each waiting with the callback `0x4e0800`
    /// (`0x4e0387`). Deviation: one per entry, where the reference keeps one per call, as the
    /// creature arm's waits are kept (`benilla_ui::script::quest_log`).
    quest_waits: std::sync::Mutex<Vec<u32>>,
}

impl GameObjectTemplates {
    /// The teardown's free of the leaderboard's callbacks, running none (`0x558ce0`).
    pub(crate) fn free_store_callbacks(&mut self) {
        self.quest_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// The key an object's template is cached under: its descriptor's `OBJECT_FIELD_ENTRY`
    /// (`[descriptor+0xc]`, `0x5f7d77`), never the guid, whose bits carry the entry only on some
    /// cores. `None` for a descriptor that has not received the field.
    fn key(fields: &ObjectFields) -> Option<u32> {
        fields.object_entry().filter(|&e| e != 0)
    }

    /// The creation hook's ask: it looks the template up with a callback, by the descriptor's
    /// entry and the guid (`0x5f7c40`, `0x5f7d81`), so a refused entry is asked again by the next
    /// spawn. Every spawn of a template shares the one pending query.
    pub(crate) fn request_at_create(
        &self,
        guid: u64,
        fields: &ObjectFields,
        commands: &Sender<ClientCommand>,
    ) {
        if let Some(entry) = Self::key(fields) {
            self.templates
                .lookup(entry, || Self::send(entry, guid, commands));
        }
    }

    fn send(entry: u32, guid: u64, commands: &Sender<ClientCommand>) {
        debug!("go: asking template (entry {entry}, guid {guid:#x})");
        let _ = commands.send(ClientCommand::GameObjectQuery { entry, guid });
    }

    /// The template store, the one `source wdb` saves.
    pub(crate) fn template_store(&self) -> &QueryCache<u32, GoTemplate> {
        &self.templates
    }

    pub(crate) fn template_store_mut(&mut self) -> &mut QueryCache<u32, GoTemplate> {
        &mut self.templates
    }

    /// A refused entry (`SMSG_GAMEOBJECT_QUERY_RESPONSE` with the top bit set, `0x5588e0`): no
    /// template, and the next lookup asks again ([`QueryCache::refuse`]).
    pub(crate) fn refuse(&mut self, entry: u32) {
        self.templates.refuse(entry);
    }

    /// Whether the server refused `entry` and nothing has asked for it since.
    #[cfg(test)]
    pub(crate) fn is_unknown(&self, entry: u32) -> bool {
        self.templates.answered_unknown(entry)
    }

    /// Records a `SMSG_GAMEOBJECT_QUERY_RESPONSE`.
    pub(crate) fn insert(&mut self, entry: u32, type_id: u32, name: String, data: &[i32; 24]) {
        let lock_id = go_lock_slot(type_id)
            .and_then(|slot| data.get(slot))
            .map(|&v| v.max(0) as u32)
            .unwrap_or(0);
        // The reference resolves both slots by `0x621b00(type, semantic 0x12)`.
        let highlight_column = match type_id {
            5 => data[1] != 0,
            29 => data[19] != 0,
            _ => false,
        };
        // Adjacent to the highlight column but a different question: placement.
        let floating_tooltip = type_id == 5 && data[0] != 0;
        let meeting_stone = (type_id == 23).then(|| MeetingStoneTemplate {
            min_level: data[0].max(0) as u32,
            max_level: data[1].max(0) as u32,
            area: data[2].max(0) as u32,
        });
        // vmangos `GameObjectInfo::moTransport`.
        let mo_transport = (type_id == 15).then(|| MoTransport {
            taxi_path_id: data[0].max(0) as u32,
            move_speed: data[1] as u32,
            accel_rate: data[2] as u32,
        });
        self.templates.insert(
            entry,
            GoTemplate {
                lock_id,
                name,
                highlight_column,
                floating_tooltip,
                meeting_stone,
                mo_transport,
                data: *data,
            },
        );
    }

    /// The leaderboard's lookup of `entry` inside its call: a miss asks, a refused entry again, and
    /// waits with the callback `0x4e0800` (`0x4e0387`-`0x4e039c`).
    pub(crate) fn ask_for_quest(&self, entry: u32, commands: &Sender<ClientCommand>) {
        if self
            .resolve_name(entry, super::query_cache::Ask::Event(commands))
            .is_none()
        {
            let mut waits = self.quest_waits.lock().unwrap_or_else(|e| e.into_inner());
            if !waits.contains(&entry) {
                waits.push(entry);
            }
        }
    }

    /// The answer for `entry` landed, or was refused: whether the leaderboard waited on it, the
    /// wait spent either way.
    pub(crate) fn take_quest_wait(&mut self, entry: u32) -> bool {
        let waits = self
            .quest_waits
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        let before = waits.len();
        waits.retain(|&e| e != entry);
        waits.len() != before
    }

    /// A template's name by entry, read without a callback (the cache `0xc0e318`).
    pub(crate) fn name(&self, entry: u32) -> Option<&str> {
        self.templates.get(entry).map(|t| t.name.as_str())
    }

    /// A template's name by entry, read as `ask` says, a miss asked with no spawn's guid: the inbox
    /// header's game object sender (`0x558560` with the callback `0x4af080`, `0x4aee94`).
    pub(crate) fn resolve_name(
        &self,
        entry: u32,
        ask: super::query_cache::Ask<'_>,
    ) -> Option<&str> {
        self.templates
            .read(entry, ask, |commands| Self::send(entry, 0, commands))
            .map(|t| t.name.as_str())
    }

    /// The cached template for a GameObject, found through its own descriptor.
    pub(crate) fn of(&self, fields: &ObjectFields) -> Option<&GoTemplate> {
        Self::key(fields).and_then(|e| self.templates.get(e))
    }

    /// [`Self::of`] for a guid, through the streamed object (`ClntObjMgrObjectPtr`, `0x468460`);
    /// `None` for an object that is not streamed, and for any kind but a GameObject, whose entry
    /// names another table.
    pub(crate) fn of_guid(&self, objects: &ObjectWorld, guid: u64) -> Option<&GoTemplate> {
        objects
            .object(guid)
            .filter(|f| f.fields.object_type() == Some(ObjectType::GameObject))
            .and_then(|f| self.of(&f.fields))
    }
}

/// The `data[]` slot of a type's lockId (vmangos `GameObjectInfo::GetLockId`).
fn go_lock_slot(type_id: u32) -> Option<usize> {
    match type_id {
        // DOOR(0), BUTTON(1): data[0] = startOpen, data[1] = lockId.
        0 | 1 => Some(1),
        // QUESTGIVER(2), CHEST(3, also gathering nodes), TRAP(6), GOOBER(10), AREADAMAGE(12),
        // CAMERA(13), FLAGSTAND(24), FLAGDROP(26).
        2 | 3 | 6 | 10 | 12 | 13 | 24 | 26 => Some(0),
        // FISHINGHOLE(25).
        25 => Some(4),
        _ => None,
    }
}

/// A GameObject's descriptor as a create leaves it: `OBJECT_FIELD_TYPE` and `OBJECT_FIELD_ENTRY`.
#[cfg(test)]
pub(crate) fn test_fields(entry: u32) -> ObjectFields {
    use benilla_protocol::field::FIELD_OBJECT_ENTRY;
    // `OBJECT_FIELD_TYPE` is field 2: `TYPEMASK_OBJECT | TYPEMASK_GAMEOBJECT`.
    ObjectFields::from_pairs(&[(2, 0x21), (FIELD_OBJECT_ENTRY, entry)])
}

/// [`test_fields`] with `GAMEOBJECT_TYPE_ID` (field 21), which names the object's data columns.
#[cfg(test)]
pub(crate) fn test_typed_fields(entry: u32, type_id: u32) -> ObjectFields {
    use benilla_protocol::field::FIELD_OBJECT_ENTRY;
    ObjectFields::from_pairs(&[(2, 0x21), (FIELD_OBJECT_ENTRY, entry), (21, type_id)])
}

impl GameObjectTemplates {
    /// Actual decoded packet installation; no UI callback runs while filing it.
    pub(crate) fn event(&mut self, event: &SessionEvent) -> bool {
        match event {
            SessionEvent::GameObjectInfo {
                entry,
                type_id,
                name,
                data,
                ..
            } => self.insert(*entry, *type_id, name.clone(), data),
            SessionEvent::GameObjectUnknown { entry } => self.refuse(*entry),
            SessionEvent::MeetingStoneSetQueue { area, .. } => {
                self.queued_area = *area;
                return false;
            }
            _ => return false,
        }
        true
    }
    pub(crate) fn clear_pending(&mut self) {
        self.templates.clear_pending();
    }
}

/// The source strategy reads: highlightable controls use/priority; mouseover is separate.
pub(crate) fn pick_policy(
    s: &super::host::SharedState,
    c: &super::ClientCatalogs,
    guid: u64,
) -> Option<(bool, bool)> {
    let go = s.objects.object(guid)?;
    let f = &go.fields;
    if f.object_type() != Some(ObjectType::GameObject) {
        return None;
    }
    let me = s
        .objects
        .active_player()
        .and_then(|g| s.objects.object(g))
        .map(|o| &o.fields);
    let reaction = strategy::go_reaction(Some(&c.factions), f.gameobject_faction(), me);
    let overrides = strategy::GoOverrides {
        channel_owned: strategy::fishing_channel_owned(me, Some(guid)),
        meeting_stone_queued: strategy::meeting_stone_queued(
            s.gameobjects
                .of(f)
                .and_then(|t| t.meeting_stone.map(|m| m.area)),
            s.gameobjects.queued_area,
        ),
    };
    let highlighted = strategy::go_highlightable(f, reaction, overrides);
    let mouseover = strategy::mouseover_eligible(
        f.gameobject_type_id(),
        f.gameobject_flags(),
        f.gameobject_dynamic_flags(),
        s.gameobjects.of(f).map(|t| t.highlight_column),
        reaction,
        overrides,
    );
    Some((mouseover, highlighted))
}
/// TargetingWantsGameObject's lock predicate, independent of opener skill values.
pub(crate) fn spell_opens(
    s: &super::host::SharedState,
    c: &super::ClientCatalogs,
    guid: u64,
    id: u32,
    item_guid: Option<u64>,
) -> bool {
    let Some(go) = s
        .objects
        .object(guid)
        .filter(|o| o.fields.object_type() == Some(ObjectType::GameObject))
    else {
        return false;
    };
    let Some(t) = s.gameobjects.of(&go.fields) else {
        return false;
    };
    let Some(slots) = c
        .inventory
        .locks
        .as_ref()
        .and_then(|l| l.slots(t.lock_id))
        .filter(|_| t.lock_id != 0)
    else {
        return false;
    };
    let Some(d) = c.spells.as_ref().and_then(|p| p.catalog.get(id)) else {
        return false;
    };
    let item = item_guid
        .and_then(|g| s.objects.object(g))
        .filter(|o| o.fields.is_item())
        .and_then(|o| o.fields.object_entry());
    lock::spell_opens_lock(
        slots,
        d,
        lock::go_facts(Some((
            &go.fields,
            strategy::ResolvedState::descriptor(&go.fields).state,
        ))),
        item,
    )
}
/// Full cursor grade: record caster, lock-slot Action and actual modified range.
pub(crate) fn can_target_pending(
    s: &super::host::SharedState,
    c: &super::ClientCatalogs,
    guid: u64,
) -> bool {
    let Some((id, commit, word)) = s.spell_state.targeting.pending() else {
        return false;
    };
    if word & 0x4800 == 0 || !spell_opens(s, c, guid, id, commit.item_guid()) {
        return false;
    }
    let caster_guid = commit.unit_caster().or(s.objects.active_player());
    let caster = caster_guid;
    let Some((caster, go)) = caster
        .and_then(|g| s.objects.object(g))
        .zip(s.objects.object(guid))
    else {
        return false;
    };
    let Some((from, to)) = caster.pose().zip(go.pose()) else {
        return false;
    };
    let Some((spells, d)) = c
        .spells
        .as_ref()
        .and_then(|a| a.catalog.get(id).map(|d| (a, d)))
    else {
        return true;
    };
    let Some(row) = spells.ranges.get(d.range_index) else {
        return true;
    };
    let facts = super::spell_facts::ActualFacts::from_state(s);
    let unit = if caster_guid == s.objects.active_player() {
        facts.range_caster()
    } else {
        caster_guid
            .and_then(|g| facts.range_unit(g))
            .unwrap_or(benilla_formats::RangeUnit::still(1.5))
    };
    let attack_target = caster
        .fields
        .unit_target()
        .and_then(|g| facts.range_unit(g));
    let (min, max) = s
        .spell_state
        .modifiers
        .min_max_range(
            d,
            Some(row),
            unit,
            benilla_formats::RangeTargets {
                target: None,
                attack_target,
            },
        )
        .unwrap_or_default();
    let dist = from
        .position
        .into_iter()
        .zip(to.position)
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f32>();
    min * min <= dist && dist <= max * max
}

/// The original GO cursor classification, latched with the press pick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GoCursor {
    pub(crate) stem: &'static str,
    pub(crate) unable: bool,
}
pub(crate) fn cursor(
    s: &super::host::SharedState,
    c: &super::ClientCatalogs,
    guid: u64,
) -> Option<GoCursor> {
    cursor_at_distance(s, c, guid, None)
}
/// The native hover has already settled the actual entity transforms. Other
/// press/host callers retain their canonical-pose range through `cursor`.
pub(crate) fn cursor_at_distance(
    s: &super::host::SharedState,
    c: &super::ClientCatalogs,
    guid: u64,
    actual_dist_sq: Option<f32>,
) -> Option<GoCursor> {
    if !pick_policy(s, c, guid)?.1 {
        return None;
    }
    let go = s.objects.object(guid)?;
    let me_guid = s.objects.active_player()?;
    let me = s.objects.object(me_guid)?;
    let fields = &go.fields;
    let ty = fields.gameobject_type_id();
    let state = strategy::ResolvedState::descriptor(fields);
    let tmpl = s.gameobjects.of(fields);
    let lock_id = tmpl.map_or(0, |t| t.lock_id);
    let slots = c
        .inventory
        .locks
        .as_ref()
        .and_then(|l| l.slots(lock_id))
        .filter(|_| lock_id != 0);
    let cursor =
        slots.and_then(|slots| c.inventory.lock_types.as_ref()?.cursor_name(slots[0].index));
    let stem = match ty {
        9 => "Inspect",
        18 | 19 | 28 => "Mail",
        _ => match cursor {
            Some("PickLock") => "PickLock",
            Some("GatherHerbs") => "GatherHerbs",
            Some("Mine") => "Mine",
            _ => "Interact",
        },
    };
    let refused = strategy::go_player_refusal(&strategy::GoUse {
        me: &me.fields,
        control_lost: s.objects.control_lost,
        forms: c.spells.as_ref().map(|p| &p.forms),
        go: fields,
        state,
        template: tmpl,
        has_lock_row: slots.is_some(),
    })
    .is_some();
    let facts = lock::go_facts(Some((fields, state.state)));
    let outcome = slots.map(|slots| {
        lock::resolve_lock(
            slots,
            &s.action_state.book.openers,
            c.spells.as_ref(),
            c.skill_lines.as_ref(),
            Some(&me.fields),
            &s.objects,
            facts,
            &mut None,
        )
    });
    let lock_unmet = outcome.is_some_and(|o| o.blocks_usable(facts.flag_locked));
    let opener = match outcome {
        Some(lock::LockOutcome::OpenBySpell(id)) => Some(id),
        Some(lock::LockOutcome::OpenByKey(entry)) => s
            .casting_items
            .template(entry, 0, super::query_cache::Ask::Read)
            .and_then(|t| t.use_spell.as_ref())
            .map(|u| u.spell_id),
        _ => None,
    };
    let range = opener.and_then(|id| opener_range(s, c, id));
    let distance = actual_dist_sq.or_else(|| {
        Some(
            me.pose()?
                .position
                .into_iter()
                .zip(go.pose()?.position)
                .map(|(a, b)| (a - b) * (a - b))
                .sum::<f32>(),
        )
    })?;
    Some(GoCursor {
        stem,
        unable: stem != "PickLock"
            && (refused
                || lock_unmet
                || strategy::go_destroyed(state.state, opener.is_some())
                || !strategy::go_in_reach(distance, ty, range)),
    })
}
pub(crate) fn opener_range(
    s: &super::host::SharedState,
    c: &super::ClientCatalogs,
    id: u32,
) -> Option<f32> {
    let spells = c.spells.as_ref()?;
    let d = spells.catalog.get(id)?;
    let me = s
        .objects
        .active_player()
        .and_then(|g| s.objects.object(g))?;
    let facts = super::spell_facts::ActualFacts::from_state(s);
    let targets = benilla_formats::RangeTargets {
        target: None,
        attack_target: me.fields.unit_target().and_then(|g| facts.range_unit(g)),
    };
    Some(
        s.spell_state
            .modifiers
            .min_max_range(
                d,
                spells.ranges.get(d.range_index),
                facts.range_caster(),
                targets,
            )
            .map_or(0., |(_, max)| max),
    )
}
