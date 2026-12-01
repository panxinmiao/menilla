//! The source roster's live readers and its actual packet-lane UI consumer.
use super::{
    group::{
        self, GroupArg, GroupAsOf, GroupDebt, GroupEffect, GroupFieldNotice, GroupLine,
        GroupSignal, GroupView,
    },
    host::{display_line, SharedState},
    query_cache::Ask,
    ClientCatalogs, HostAction, NativeSession, SessionFrame, WorldHost,
};
use benilla_protocol::messages::RaidInstanceEntry;
use benilla_ui::script::{
    live::LiveAsk, GroupCells, GroupCellsQuery, GroupRow, GroupRows, GroupRowsQuery,
    MemberOrPetQuery, MemberQuery, Membership, RaidMemberInfo, RaidRowQuery, RosterName,
    RosterNames, RosterNamesQuery, RowQuery, SavedInstanceInfo, ScriptValue, UiScript, UnitBase,
    UnitState,
};

#[cfg(test)]
mod call_tests;
mod calls;

/// The installed Map.dbc supplies the localized name. Unknown maps retain their ids.
fn saved_list(entries: &[RaidInstanceEntry], catalogs: &ClientCatalogs) -> Vec<SavedInstanceInfo> {
    entries
        .iter()
        .map(|e| SavedInstanceInfo {
            name: catalogs
                .inventory
                .maps
                .as_ref()
                .and_then(|maps| maps.name(e.map))
                .map_or_else(|| e.map.to_string(), str::to_owned),
            instance: e.instance,
            reset: e.reset,
        })
        .collect()
}

pub(super) fn seed_vm(script: &mut UiScript, shared: &SharedState, catalogs: &ClientCatalogs) {
    script.set_saved_instances(saved_list(&shared.group.saved_instances, catalogs));
}

fn line_text(script: &UiScript, line: &GroupLine) -> String {
    use benilla_ui::strings::{fill, Arg};
    let words: Vec<_> = line
        .args
        .iter()
        .map(|arg| match arg {
            GroupArg::Global(key) => script.global_text(key),
            GroupArg::UnknownObject => script.unknown_object_text(),
            GroupArg::S(_) | GroupArg::D(_) => String::new(),
        })
        .collect();
    let args: Vec<_> = line
        .args
        .iter()
        .zip(&words)
        .map(|(arg, word)| match arg {
            GroupArg::S(text) => Arg::S(text),
            GroupArg::D(value) => Arg::D(*value),
            GroupArg::Global(_) | GroupArg::UnknownObject => Arg::S(word),
        })
        .collect();
    fill(&script.global_text(line.key), &args)
}

pub(super) fn as_of(shared: &SharedState) -> GroupAsOf<'_> {
    shared
        .group_view
        .as_ref()
        .map_or_else(|| shared.group.as_of_now(), GroupView::as_of)
}

/// RowQuery/GroupRowsQuery are the source UnitTokenGlobals roster reads; the
/// existing UnitTokenObjects host supplies each held member's current pet.
pub(super) fn read_live(
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    ask: &mut LiveAsk<'_>,
) -> bool {
    let group = as_of(shared);
    let cells = group.cells;
    let own = shared.objects.active_player();
    let row = |base| row(group, base);
    ask.answer(|_: &GroupCellsQuery| {
        let mut party = [0; 4];
        for (slot, m) in party.iter_mut().zip(cells.party_slots()) {
            *slot = m.guid;
        }
        let loot = cells.loot_cells();
        let method = match loot.method {
            0 => "freeforall",
            1 => "roundrobin",
            2 => "master",
            3 => "group",
            4 => "needbeforegreed",
            _ => "ERROR!",
        };
        let master_looter = (loot.master != 0)
            .then(|| {
                if Some(loot.master) == own {
                    Some(0)
                } else {
                    cells
                        .party_slots()
                        .position(|m| m.guid == loot.master)
                        .map(|i| i as u32 + 1)
                }
            })
            .flatten();
        Some(GroupCells {
            party,
            raid_count: cells.raid_rows().count() as u32,
            leader_index: cells.leader_index,
            leader_guid: cells.leader,
            own_guid: own.unwrap_or(0),
            loot_method: method.into(),
            master_looter,
            loot_threshold: u32::from(loot.threshold),
        })
    }) || ask.answer(|q: &RaidRowQuery| Some(raid_row(shared, catalogs, group, q.0)))
        || ask.answer(|q: &MemberQuery| {
            let rank = (q.0 != 0)
                .then(|| cells.raid.iter().find(|r| r.guid == q.0).map(|r| r.rank))
                .flatten();
            Some(Membership {
                party: q.0 != 0 && (own == Some(q.0) || cells.party_slots().any(|m| m.guid == q.0)),
                raid: rank.is_some(),
                rank,
            })
        })
        || ask.answer(|q: &RowQuery| row(q.0))
        || ask.answer(|_: &GroupRowsQuery| {
            Some(GroupRows {
                party: [0, 1, 2, 3].map(|i| row(UnitBase::Party(i)).unwrap_or_default()),
                raid: (0..40)
                    .map(|i| row(UnitBase::Raid(i)).unwrap_or_default())
                    .collect(),
            })
        })
        || ask.answer(|q: &MemberOrPetQuery| {
            let rows: Vec<_> = if q.raid {
                cells.raid_rows().collect()
            } else {
                cells.party_slots().map(|m| m.guid).collect()
            };
            Some(
                q.guid != 0
                    && rows.into_iter().any(|member| {
                        member == q.guid
                            || group::records::pet_guid_in(
                                group.records,
                                member,
                                shared.objects.object(member).map(|o| &o.fields),
                                true,
                            ) == Some(q.guid)
                    }),
            )
        })
        || ask.answer(|_: &RosterNamesQuery| {
            let entry = |name: &str, guid| RosterName {
                name: name.into(),
                guid,
                held: shared.objects.object(guid).is_some_and(|o| o.is_unit()),
            };
            Some(RosterNames {
                party: cells
                    .party_slots()
                    .map(|m| entry(&m.name, m.guid))
                    .collect(),
                raid: cells.raid.iter().map(|r| entry(&r.name, r.guid)).collect(),
            })
        })
}

fn row(group: GroupAsOf<'_>, base: UnitBase) -> Option<GroupRow> {
    let (member, online_only) = match base {
        UnitBase::Party(i) | UnitBase::PartyPet(i) => (
            usize::try_from(i)
                .ok()
                .and_then(|i| group.cells.party_slots().nth(i))
                .map_or(0, |m| m.guid),
            true,
        ),
        UnitBase::Raid(i) | UnitBase::RaidPet(i) => (
            usize::try_from(i)
                .ok()
                .and_then(|i| group.cells.raid_rows().nth(i))
                .unwrap_or(0),
            false,
        ),
        _ => return None,
    };
    let pet_record =
        group::records::pet_guid_in(group.records, member, None, online_only).unwrap_or(0);
    Some(GroupRow { member, pet_record })
}

fn raid_row(
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    group: GroupAsOf<'_>,
    index: usize,
) -> Option<RaidMemberInfo> {
    use benilla_protocol::messages::{member_status, PartyMemberStatsInfo};
    let stored = group.cells.raid.get(index)?;
    let zone_name = |zone| {
        catalogs
            .areas
            .name(catalogs.areas.top_zone(zone).unwrap_or(zone))
            .map(str::to_owned)
    };
    let own = shared
        .objects
        .active_player()
        .and_then(|g| shared.objects.object(g).map(|o| (g, &o.fields)));
    // Held raid rows read the viewer's area underfoot at the time of the Lua call.
    let our_zone = || own.and(shared.service_area).and_then(zone_name);
    let make = |name: String, level, zone, online, ninth, class: Option<u8>| {
        let class = class.and_then(|c| {
            catalogs
                .classes
                .name(u32::from(c))
                .zip(catalogs.classes.file(u32::from(c)))
        });
        RaidMemberInfo {
            name,
            guid: stored.guid,
            rank: stored.rank,
            subgroup: u32::from(stored.subgroup & group::GROUP_MEMBER_SUBGROUP),
            level,
            class: class.map(|(n, _)| n.into()),
            class_file: class.map(|(_, f)| f.into()),
            zone,
            online,
            ninth,
        }
    };
    if !stored.own {
        let class = shared.names.player_traits(stored.guid).map(|(_, c, _)| c);
        let (level, zone, online, ninth) = match shared.objects.object(stored.guid) {
            Some(o) => (
                o.fields.unit_level().unwrap_or(0),
                our_zone(),
                true,
                o.fields.unit_health().unwrap_or(0) as i32 <= 0,
            ),
            None => {
                let record = group.records.get(&stored.guid);
                let online = record.is_some_and(PartyMemberStatsInfo::is_online);
                (
                    record
                        .filter(|_| online)
                        .and_then(|r| r.level)
                        .map_or(0, u32::from),
                    record
                        .filter(|_| online)
                        .and_then(|r| r.zone)
                        .and_then(|z| zone_name(u32::from(z))),
                    online,
                    online && record.and_then(|r| r.status).unwrap_or(0) & member_status::DEAD != 0,
                )
            }
        };
        return Some(make(stored.name.clone(), level, zone, online, ninth, class));
    }
    let own = own.filter(|(g, _)| *g == stored.guid);
    Some(make(
        shared
            .names
            .resolve_unit(stored.guid, None, Ask::Read)
            .unwrap_or_default()
            .into(),
        own.map_or(0, |(_, f)| f.unit_level().unwrap_or(0)),
        own.and(our_zone()),
        true,
        own.is_some_and(|(_, f)| f.unit_is_dead()),
        own.and_then(|(_, f)| f.unit_class()),
    ))
}

/// Source unheld member/pet records augment the ordinary name-cache-only path.
/// No descriptor is manufactured and a record's exists bit uses member_or_pet.
pub(super) fn unheld_state(
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    guid: u64,
    player: bool,
) -> Option<UnitState> {
    if shared.objects.object(guid).is_some() {
        return None;
    }
    let group = as_of(shared);
    let me = shared.objects.active_player();
    let fields = me.and_then(|g| shared.objects.object(g).map(|o| &o.fields));
    let mut state = super::world::live_state(
        &shared.objects,
        guid,
        catalogs,
        &shared.names,
        Some(&shared.commands),
        player,
    );
    state.raid_target = shared.group.raid_target_index(guid);
    state.exists = group.member_or_pet(guid, me.map(|g| (g, fields)), |g| {
        shared.objects.object(g).map(|o| &o.fields)
    });
    if let Some(record) = group.member_record(guid) {
        group::seat_member_record(&mut state, record);
        state.faction_group = fields
            .and_then(|f| f.unit_faction_template())
            .and_then(|id| catalogs.factions.template(id))
            .and_then(|t| {
                catalogs
                    .factions
                    .faction_group_internal_name(t.group_mask & 6)
            })
            .map(str::to_owned);
        state.tooltip.party = group::party_record(group, guid, Some(&catalogs.areas));
    } else if let Some((owner, record)) = group.pet_record(guid) {
        group::seat_pet_record(&mut state, owner, record);
    }
    Some(state)
}

pub(super) fn roster_aura_slots(shared: &SharedState, guid: u64) -> Vec<(u8, u16)> {
    group::roster_aura_slots_in(as_of(shared).records, guid).collect()
}

/// Called by ObjectWorld's actual before-deactivate observer, while the old
/// descriptor remains live. `unknown_object` is the current VM's text, absent
/// with no VM; `zone` is the committed zone (the source reads 0 before commit).
#[allow(clippy::too_many_arguments)]
pub(super) fn deactivate_member(
    group: &mut group::GroupState,
    objects: &menilla_session::world::ObjectWorld,
    names: &super::names::NameCache,
    guid: u64,
    zone: Option<u32>,
    unknown_object: Option<&str>,
    commands: &crossbeam_channel::Sender<menilla_session::ClientCommand>,
    disable: bool,
) {
    let Some(object) = objects.object(guid) else {
        return;
    };
    let pet = object
        .fields
        .unit_pet_guid()
        .and_then(|g| objects.object(g).map(|p| (g, p)));
    let pet_name = pet
        .and_then(|(g, p)| names.resolve_unit(g, Some(&p.fields), Ask::Read))
        .or(unknown_object)
        .unwrap_or_default();
    let position = object.pose().map_or([0.; 3], |p| p.position);
    let word = |value: f32| benilla_ui::script::ftol(f64::from(value)) as i16;
    group.snapshot_member(
        guid,
        &object.fields,
        pet.map(|(_, p)| &p.fields),
        pet_name,
        zone.unwrap_or(0) as u16,
        (word(position[0]), word(position[1])),
        commands,
    );
    if disable && object.fields.created_as() == Some(benilla_protocol::messages::ObjectType::Player)
    {
        group.member_object(guid, false);
    }
}

/// The source worldport destructor pass walks the wire's stored members while
/// the old object world still stands. Its snapshots do not signal DISABLE.
pub(super) fn deactivate_roster(
    group: &mut group::GroupState,
    objects: &menilla_session::world::ObjectWorld,
    names: &super::names::NameCache,
    zone: Option<u32>,
    unknown_object: Option<&str>,
    commands: &crossbeam_channel::Sender<menilla_session::ClientCommand>,
) {
    let streamed: Vec<_> = group
        .members
        .iter()
        .map(|m| m.guid)
        .filter(|g| objects.object(*g).is_some())
        .collect();
    for guid in streamed {
        deactivate_member(
            group,
            objects,
            names,
            guid,
            zone,
            unknown_object,
            commands,
            false,
        );
    }
}

impl NativeSession {
    /// Called at the packet lane's real place. Unknown consumers stay explicit.
    pub(super) fn deliver_group_debt(
        &mut self,
        debt: GroupDebt,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) {
        if matches!(debt.effect, GroupEffect::QuestReask) {
            self.shared.borrow_mut().quest_statuses.bump_reask();
            return;
        }
        let previous = if let GroupEffect::Signal { view, .. } = &debt.effect {
            let mut shared = self.shared.borrow_mut();
            let old_view = shared.group_view.replace(view.clone());
            let old_roster = std::mem::replace(
                &mut shared.group_roster,
                group::GroupRoster::of_cells(view.cells.cells()),
            );
            Some((old_view, old_roster))
        } else {
            None
        };
        let mut handled = false;
        let mut invite_line = None;
        if let Some(ui) = &mut self.world_ui {
            match &debt.effect {
                GroupEffect::Signal { signal, view } => {
                    handled = ui.script.hosted(&mut ui.host, |script| {
                        use GroupSignal::*;
                        let (event, args) = match signal {
                            MembersChanged => ("PARTY_MEMBERS_CHANGED", vec![]),
                            LeaderChanged => ("PARTY_LEADER_CHANGED", vec![]),
                            LootMethodChanged => ("PARTY_LOOT_METHOD_CHANGED", vec![]),
                            RaidRosterUpdate => ("RAID_ROSTER_UPDATE", vec![]),
                            RaidTargetUpdate => {
                                script.refresh_nameplate_raid_icons();
                                ("RAID_TARGET_UPDATE", vec![])
                            }
                            MemberEnabled(slot) => (
                                "PARTY_MEMBER_ENABLE",
                                vec![ScriptValue::Int(i64::from(*slot))],
                            ),
                            MemberDisabled(slot) => (
                                "PARTY_MEMBER_DISABLE",
                                vec![ScriptValue::Int(i64::from(*slot))],
                            ),
                            InviteCancel => ("PARTY_INVITE_CANCEL", vec![]),
                            InviteRequest(inviter) => {
                                script.fire_event(
                                    "PARTY_INVITE_REQUEST",
                                    vec![ScriptValue::Str(inviter.clone())],
                                );
                                invite_line = Some(GroupDebt {
                                    at: debt.at,
                                    effect: GroupEffect::Signal {
                                        signal: Line(group::GroupLine::s(
                                            "ERR_INVITED_TO_GROUP_S",
                                            inviter,
                                        )),
                                        view: view.clone(),
                                    },
                                });
                                return true;
                            }
                            ReadyCheckRequest { we_lead } => {
                                script.ready_check_request(*we_lead);
                                return true;
                            }
                            ReadyCheck => ("READY_CHECK", vec![]),
                            ReadyCheckAnswer { guid, ready } => {
                                script.ready_check_answered(*guid, *ready);
                                return true;
                            }
                            RaidRebuilt { gone } => {
                                script.raid_roster_rebuilt(*gone);
                                return true;
                            }
                            Tutorial(id) => {
                                super::host::trigger_tutorial(script, &self.shared, *id);
                                return true;
                            }
                            InstanceInfo(entries) => {
                                script.set_saved_instances(saved_list(entries, &self.catalogs));
                                ("UPDATE_INSTANCE_INFO", vec![])
                            }
                            Line(line) => {
                                let text = line_text(script, line);
                                display_line(script, &self.shared, line.key, text);
                                return true;
                            }
                        };
                        script.fire_event(event, args);
                        true
                    });
                }
                GroupEffect::TokenFlags { guid, change }
                | GroupEffect::Field(GroupFieldNotice::TokenFlags { guid, change }) => {
                    if self
                        .shared
                        .borrow()
                        .objects
                        .object(*guid)
                        .is_some_and(|o| o.is_unit())
                    {
                        ui.script
                            .hosted(&mut ui.host, |s| s.unit_token_flags(*guid, *change));
                    }
                    handled = true;
                }
                GroupEffect::Field(GroupFieldNotice::Signal { guid, id }) => {
                    // Keep the full source event table: malformed power types may
                    // land on another known id; unknown ids signal nothing.
                    ui.script.hosted(&mut ui.host, |s| {
                        if let Some(event) = unit_event(*id) {
                            for token in s.unit_tokens_of(*guid) {
                                s.fire_event(event, vec![ScriptValue::Str(token)]);
                            }
                        }
                    });
                    handled = true;
                }
                GroupEffect::Field(GroupFieldNotice::TooltipUnit { guid }) => {
                    super::world_tooltip::refresh_unit_tooltip(ui, *guid);
                    handled = true;
                }
                _ => {}
            }
        }
        if matches!(debt.effect, GroupEffect::InviteAcceptSound) {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::SoundCue("igPlayerInviteAccept"));
            handled = true;
        }
        if !handled && !bindings.group_debt(debt.clone(), self.world_ui.as_mut()) {
            output.unbound_group.push(debt);
        }
        if let Some((view, roster)) = previous {
            let mut shared = self.shared.borrow_mut();
            shared.group_view = view;
            shared.group_roster = roster;
        }
        if let Some(line) = invite_line {
            self.deliver_group_debt(line, bindings, output);
        }
    }
}

/// Pinned field_events::unit_event, shared by the stats producer's numeric ids.
fn unit_event(id: u16) -> Option<&'static str> {
    Some(match id {
        0 | 2 => "UNIT_PET",
        16 => "UNIT_HEALTH",
        17 | 167 | 174 => "UNIT_MANA",
        18 => "UNIT_RAGE",
        19 => "UNIT_FOCUS",
        20 => "UNIT_ENERGY",
        21 => "UNIT_HAPPINESS",
        22 => "UNIT_MAXHEALTH",
        23 => "UNIT_MAXMANA",
        24 => "UNIT_MAXRAGE",
        25 => "UNIT_MAXFOCUS",
        26 => "UNIT_MAXENERGY",
        27 => "UNIT_MAXHAPPINESS",
        28 => "UNIT_LEVEL",
        29 => "UNIT_FACTION",
        30 => "UNIT_DISPLAYPOWER",
        40 => "UNIT_FLAGS",
        41 | 107 => "UNIT_AURA",
        120 | 121 => "UNIT_ATTACK_SPEED",
        122 | 165 | 166 => "UNIT_RANGEDDAMAGE",
        128..=131 => "UNIT_DAMAGE",
        132 => "UNIT_LOYALTY",
        135 | 136 => "UNIT_PET_EXPERIENCE",
        137 => "UNIT_DYNAMIC_FLAGS",
        143 => "UNIT_PET_TRAINING_POINTS",
        144..=148 => "UNIT_STATS",
        149..=155 => "UNIT_RESISTANCES",
        159..=161 => "UNIT_ATTACK_POWER",
        162..=164 => "UNIT_RANGED_ATTACK_POWER",
        183 => "UNIT_NAME_UPDATE",
        184 => "UNIT_PORTRAIT_UPDATE",
        185 => "UNIT_MODEL_CHANGED",
        186 => "UNIT_INVENTORY_CHANGED",
        187 => "UNIT_CLASSIFICATION_CHANGED",
        345 => "PLAYER_GUILD_UPDATE",
        407 => "PLAYER_FLAGS_CHANGED",
        522 => "UNIT_QUEST_LOG_CHANGED",
        _ => return None,
    })
}
