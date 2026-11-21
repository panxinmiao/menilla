//! Outbound party and raid calls from pinned Benilla ui_party/calls.rs and feed.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::{messages::ObjectType, ObjectFields};
use benilla_ui::script::{PartyRequest, UiScript};
use menilla_session::ClientCommand;

use crate::client::{chat, host, query_cache::Ask, tutorial, ClientHost, SharedState};

use super::as_of;

fn held_player(state: &SharedState, guid: u64) -> Option<&ObjectFields> {
    state
        .objects
        .object(guid)
        .map(|object| &object.fields)
        .filter(|fields| fields.object_type() == Some(ObjectType::Player))
}

fn unit_name(state: &SharedState, script: &UiScript, guid: u64, fields: &ObjectFields) -> String {
    state
        .names
        .resolve_unit(guid, Some(fields), Ask::Event(&state.commands))
        .map_or_else(|| script.unknown_object_text(), str::to_owned)
}

fn uninvite(state: &SharedState, script: &UiScript, guid: u64) -> ClientCommand {
    match held_player(state, guid) {
        Some(fields) => ClientCommand::GroupUninvite {
            name: unit_name(state, script, guid, fields),
        },
        None => ClientCommand::GroupUninviteGuid { guid },
    }
}

fn cached_name(state: &SharedState, guid: u64) -> Option<String> {
    state
        .names
        .resolve_player(guid, Ask::Read)
        .map(str::to_owned)
}

impl ClientHost {
    /// Send inside the hosted Lua call. The group changes only on the server's replies.
    pub(in crate::client) fn party_here(&mut self, script: &mut UiScript, request: PartyRequest) {
        let mut state = self.shared.borrow_mut();
        let command = match request {
            PartyRequest::Accept => ClientCommand::GroupAccept,
            PartyRequest::Decline => ClientCommand::GroupDecline,
            PartyRequest::Leave => ClientCommand::GroupLeave,
            PartyRequest::InviteName(name) => ClientCommand::GroupInvite { name },
            PartyRequest::InviteGuid(guid) => {
                let Some(fields) = held_player(&state, guid) else {
                    return;
                };
                let name = unit_name(&state, script, guid, fields);
                // The object-targeted invite acknowledges grouping before it sends.
                let SharedState {
                    tutorials,
                    commands,
                    ..
                } = &mut *state;
                tutorials.apply(
                    benilla_ui::script::TutorialCall::Flag(tutorial::id::GROUPING),
                    commands,
                );
                ClientCommand::GroupInvite { name }
            }
            PartyRequest::UninviteGuid(guid) => uninvite(&state, script, guid),
            PartyRequest::LootMethod {
                method,
                master,
                threshold,
            } => ClientCommand::LootMethod {
                method,
                master,
                threshold,
            },
            PartyRequest::LootThreshold(threshold) => ClientCommand::LootMethod {
                method: u32::from(state.group.loot_stored.method),
                master: state.group.loot_stored.master,
                threshold,
            },
            PartyRequest::SetRaidTarget { guid, index } => {
                let icon = index.wrapping_sub(1);
                if icon < 8 {
                    let relations = state.relations(&self.catalogs);
                    let markable = as_of(&state).member_or_pet(guid, None, |member| {
                        state.objects.object(member).map(|o| &o.fields)
                    }) || relations.me().zip(relations.unit(guid)).is_some_and(
                        |(me, unit)| {
                            !unit.is_player
                                || relations.get().can_cooperate(&me, &unit)
                                || me.guid == guid
                        },
                    );
                    if !markable {
                        drop(state);
                        host::display_key(script, &self.shared, "ERR_INVALID_RAID_TARGET");
                        return;
                    }
                    ClientCommand::SetRaidTarget { icon, guid }
                } else {
                    let Some(icon) = state.group.raid_target_index(guid).checked_sub(1) else {
                        return;
                    };
                    ClientCommand::SetRaidTarget { icon, guid: 0 }
                }
            }
            PartyRequest::ConvertToRaid => ClientCommand::GroupRaidConvert,
            PartyRequest::SetSubgroup { index, group } => {
                let Some(subgroup) = (1..=8).contains(&group).then(|| (group - 1) as u8) else {
                    return;
                };
                let Some(row) = index
                    .checked_sub(1)
                    .and_then(|row| as_of(&state).cells.raid.get(row as usize))
                    .filter(|row| row.subgroup != subgroup)
                else {
                    return;
                };
                let Some(name) = cached_name(&state, row.guid) else {
                    return;
                };
                ClientCommand::GroupChangeSubGroup {
                    name,
                    group: subgroup,
                }
            }
            PartyRequest::SwapSubgroup { index, other } => {
                let raid = as_of(&state).cells.raid;
                let row = |index: u32| index.checked_sub(1).and_then(|i| raid.get(i as usize));
                let Some((a, b)) = row(index)
                    .zip(row(other))
                    .filter(|(a, b)| a.subgroup != b.subgroup)
                else {
                    return;
                };
                let Some((name, other)) =
                    cached_name(&state, a.guid).zip(cached_name(&state, b.guid))
                else {
                    return;
                };
                ClientCommand::GroupSwapSubGroup { name, other }
            }
            PartyRequest::PromoteGuid(guid) => ClientCommand::GroupSetLeader { guid },
            PartyRequest::AssistantLeader { guid, grant } => {
                ClientCommand::GroupAssistantLeader { guid, grant }
            }
            PartyRequest::UninviteRaid(index) => {
                let Some(row) = index
                    .checked_sub(1)
                    .and_then(|row| as_of(&state).cells.raid.get(row as usize))
                else {
                    return;
                };
                uninvite(&state, script, row.guid)
            }
            PartyRequest::ReadyCheckStart => ClientCommand::ReadyCheckStart,
            PartyRequest::ReadyCheckAnswer(status) => ClientCommand::ReadyCheckAnswer { status },
            PartyRequest::RequestRaidInfo => ClientCommand::RequestRaidInfo,
            PartyRequest::SystemLine(text) => {
                drop(state);
                chat::system_line(script, &self.shared, text);
                return;
            }
        };
        let _ = state.commands.send(command);
    }
}
