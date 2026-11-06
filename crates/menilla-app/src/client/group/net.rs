//! Source group packet appliers over the canonical object/name owners.
use benilla_protocol::{messages::ObjectType, ObjectFields, SessionEvent};
use crossbeam_channel::Sender;
use menilla_session::{world::ObjectWorld, ClientCommand};

use super::{stamp, GroupDebt, GroupEffect, GroupState, RosterRelease};
use crate::client::{names::NameCache, query_cache::Ask};

impl GroupState {
    /// NameCache must file PlayerName before this listener. `self_guid` is the
    /// source session SelfGuid, retained through worldports, not a roster guess.
    pub(crate) fn event(
        &mut self,
        event: &SessionEvent,
        objects: &ObjectWorld,
        names: &NameCache,
        self_guid: Option<u64>,
        commands: &Sender<ClientCommand>,
    ) -> Option<Vec<GroupDebt>> {
        let mut extra = Vec::new();
        match event {
            SessionEvent::GroupInvite { inviter } => self.apply_invited(inviter),
            SessionEvent::GroupCancel => self.apply_invite_cancelled(),
            SessionEvent::GroupDecline { name } => {
                self.apply_declined(name);
            }
            SessionEvent::GroupUninvited => {
                self.apply_uninvited();
            }
            SessionEvent::GroupDestroyed => {
                self.apply_destroyed();
            }
            SessionEvent::GroupLeaderChanged { name } => {
                let own = self_guid.and_then(|g| names.resolve_player(g, Ask::Read));
                self.apply_leader_changed(name, own);
            }
            SessionEvent::PartyCommandResult {
                operation,
                member,
                result,
            } => {
                self.apply_command_result(*operation, member, *result);
            }
            SessionEvent::GroupList {
                group_type,
                own_flags,
                members,
                leader,
                loot,
            } => {
                let held_slots: Vec<_> = self.party_slots().map(|m| m.guid).collect();
                let held_rows: Vec<_> = self.raid_rows().collect();
                let lookup = |guid| {
                    names
                        .resolve_player(guid, Ask::Event(commands))
                        .map(str::to_owned)
                };
                let cached = |guid| names.resolve_player(guid, Ask::Read).map(str::to_owned);
                let shown = self.apply_list_awaiting(
                    *group_type,
                    *own_flags,
                    members.clone(),
                    *leader,
                    *loot,
                    self_guid,
                    &lookup,
                    &cached,
                );
                if shown.invite_accept {
                    extra.push(GroupDebt {
                        at: stamp(),
                        effect: GroupEffect::InviteAcceptSound,
                    });
                }
                // Every listed member owns the source 1/1 placeholder; the two
                // table searches make independent requests, party then raid.
                for member in &self.members {
                    self.stats.entry(member.guid).or_insert_with(|| {
                        benilla_protocol::messages::PartyMemberStatsInfo::placeholder(
                            member.listed_online(),
                        )
                    });
                }
                for guid in self
                    .party_slots()
                    .map(|m| m.guid)
                    .filter(|g| !held_slots.contains(g))
                {
                    if objects.object(guid).is_none() {
                        let _ = commands.send(ClientCommand::RequestPartyMemberStats { guid });
                    }
                }
                for guid in self
                    .raid_rows()
                    .filter(|g| *g != 0 && !held_rows.contains(g))
                {
                    if objects.object(guid).is_none() {
                        let _ = commands.send(ClientCommand::RequestPartyMemberStats { guid });
                    }
                }
                if shown.ask_raid_targets {
                    let _ = commands.send(ClientCommand::RequestRaidTargets);
                }
                extra.push(GroupDebt {
                    at: stamp(),
                    effect: GroupEffect::QuestReask,
                });
            }
            SessionEvent::PartyMemberStats { guid, full, info } => {
                let old = self.stats.get(guid).cloned().unwrap_or_default();
                self.apply_stats(*guid, *full, (**info).clone());
                if let Some(new) = self.stats.get(guid) {
                    extra.extend(
                        super::records::record_notices(*guid, &old, new)
                            .into_iter()
                            .map(|notice| GroupDebt {
                                at: stamp(),
                                effect: GroupEffect::Field(notice),
                            }),
                    );
                }
            }
            SessionEvent::RaidTargetSet { icon, guid } => {
                self.apply_raid_target_update(*icon, *guid)
            }
            SessionEvent::RaidTargetList { entries } => self.apply_raid_target_list(entries),
            SessionEvent::ReadyCheckRequest => {
                self.apply_ready_check_request(self_guid == Some(self.leader), &|g| {
                    names.resolve_player(g, Ask::Read).map(str::to_owned)
                });
            }
            SessionEvent::ReadyCheckAnswer { guid, ready } => {
                self.apply_ready_check_answer(*guid, *ready != 0)
            }
            SessionEvent::RaidInstanceInfo { entries } => {
                self.apply_raid_instance_info(entries.clone())
            }
            SessionEvent::PlayerName { guid, name, .. } => {
                let filed = (!name.is_empty())
                    .then(|| names.resolve_player(*guid, Ask::Read))
                    .flatten();
                self.apply_player_name(*guid, filed);
            }
            SessionEvent::Disconnected { .. } => self.clear_session(),
            _ => return None,
        }
        extra.extend(self.take_debts(objects));
        extra.sort_by_key(|debt| debt.at);
        Some(extra)
    }

    /// Source roster writer effects resolved against the objects held at this
    /// packet place. The host dispatches these before applying the next packet.
    pub(crate) fn take_debts(&mut self, objects: &ObjectWorld) -> Vec<GroupDebt> {
        let mut out: Vec<_> = self
            .signals
            .take_stamped()
            .into_iter()
            .map(|(at, signal, view)| GroupDebt {
                at,
                effect: GroupEffect::Signal { signal, view },
            })
            .collect();
        let unit = |g| objects.object(g).filter(|o| o.is_unit());
        for moved in self.take_token_moves() {
            let member = unit(moved.guid)
                .filter(|m| !moved.as_player || m.fields.created_as() == Some(ObjectType::Player));
            let Some(member) = member else { continue };
            let change = |bits| {
                if moved.add {
                    benilla_ui::script::TokenChange::Add(bits)
                } else {
                    benilla_ui::script::TokenChange::Remove(bits)
                }
            };
            out.push(GroupDebt {
                at: moved.at,
                effect: GroupEffect::TokenFlags {
                    guid: moved.guid,
                    change: change(moved.bits),
                },
            });
            if let Some(pet) = member.fields.unit_pet_guid().filter(|g| unit(*g).is_some()) {
                out.push(GroupDebt {
                    at: moved.pet_at,
                    effect: GroupEffect::TokenFlags {
                        guid: pet,
                        change: change(moved.bits << 1),
                    },
                });
            }
        }
        for colour in self.take_roster_colours() {
            if unit(colour.guid)
                .is_some_and(|m| !colour.seat || m.fields.created_as() == Some(ObjectType::Player))
            {
                out.push(GroupDebt {
                    at: colour.at,
                    effect: GroupEffect::ColourInParty {
                        guid: colour.guid,
                        party: colour.party,
                    },
                });
            }
        }
        for release in self.take_released() {
            let guid = match release {
                RosterRelease::Offline(guid) => Some(guid),
                RosterRelease::Departed(member) => match unit(member) {
                    None => Some(member),
                    Some(member) => member.fields.unit_pet_guid().filter(|g| unit(*g).is_none()),
                },
            };
            if let Some(guid) = guid {
                out.push(GroupDebt {
                    at: stamp(),
                    effect: GroupEffect::Deselect { guid },
                });
            }
        }
        out.sort_by_key(|debt| debt.at);
        out
    }

    /// Source deactivate snapshot, while the retiring descriptor is still held.
    /// Zone/position and the resolved or UNKNOWNOBJECT pet-name text belong to
    /// their real host owners; no renderer pose or guessed floor is substituted.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn snapshot_member(
        &mut self,
        guid: u64,
        fields: &ObjectFields,
        pet: Option<&ObjectFields>,
        pet_name: &str,
        zone: u16,
        position: (i16, i16),
        commands: &Sender<ClientCommand>,
    ) -> bool {
        let party = self.party_slots().any(|m| m.guid == guid);
        let raid = self.raid_rows().any(|g| g == guid);
        if !party && !raid {
            return false;
        }
        self.stats
            .entry(guid)
            .or_default()
            .snapshot_descriptor(fields, pet, pet_name, zone, position);
        for present in [party, raid] {
            if present {
                let _ = commands.send(ClientCommand::RequestPartyMemberStats { guid });
            }
        }
        true
    }
}
