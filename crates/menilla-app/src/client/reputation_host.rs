//! Native placement of the pinned reputation handler's synchronous and lane debts.
use super::{
    host::SharedState, HostAction, NativeSession, ReputationDebt, SessionFrame, WorldHost,
};
use benilla_ui::script::{CallTail, ReputationCall, ScriptValue};
use std::{cell::RefCell, rc::Rc};

pub(super) enum ReputationNotice {
    Faction,
    Reaction(u64),
    Tutorial,
}

pub(super) fn apply_call(
    shared: &Rc<RefCell<SharedState>>,
    call: ReputationCall,
) -> Option<CallTail> {
    let (mut store, player, commands) = {
        let shared = shared.borrow();
        (
            shared.reputations.clone(),
            shared.reputation_player(),
            shared.commands.clone(),
        )
    };
    let mut debts = Vec::new();
    let tail = store.apply_call(call, player, &commands, |debt| debts.push(debt));
    let shared = shared.clone();
    Some(Box::new(move |script| {
        for debt in debts {
            match debt {
                ReputationDebt::NotInCombat => {
                    super::host::display_key(script, &shared, "ERR_NOT_IN_COMBAT")
                }
                ReputationDebt::SendFailed(command) => shared
                    .borrow_mut()
                    .errors
                    .push(format!("world command owner closed: {command}")),
                _ => unreachable!("reputation verb emitted a packet-only debt"),
            }
        }
        if let Some(tail) = tail {
            tail(script);
        }
    }))
}

/// Source RefreshReaction: self, summon, charm, then the sorted held-unit sweep.
fn reaction_guids(shared: &SharedState) -> Vec<u64> {
    use benilla_protocol::OwnerFallback;
    let Some(me) = shared.objects.self_guid() else {
        return Vec::new();
    };
    let Some(object) = shared.objects.object(me) else {
        return Vec::new();
    };
    let mut guids = vec![me];
    guids.extend(
        [object.fields.unit_summon(), object.fields.unit_charm()]
            .into_iter()
            .flatten(),
    );
    let mut others: Vec<_> = shared
        .objects
        .objects()
        .filter(|&(guid, record)| {
            record.is_unit()
                && guid != me
                && record.fields.unit_owner(OwnerFallback::SummonedBy) != Some(me)
        })
        .map(|(guid, _)| guid)
        .collect();
    others.sort_unstable();
    guids.extend(others);
    guids.retain(|&guid| guid != 0);
    guids
}

impl NativeSession {
    pub(super) fn reputation_event(
        &mut self,
        event: &benilla_protocol::SessionEvent,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) -> bool {
        let (mut store, player) = {
            let shared = self.shared.borrow();
            (shared.reputations.clone(), shared.reputation_player())
        };
        let catalogs = self.catalogs.clone();
        store.event(event, Some(&catalogs.factions), player, |debt| match debt {
            ReputationDebt::List(op) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script
                        .hosted(&mut ui.host, |script| script.apply_reputation_ops(vec![op]));
                }
            }
            ReputationDebt::UpdateFaction => self
                .reputation_lane
                .push((super::group::stamp(), ReputationNotice::Faction)),
            ReputationDebt::RefreshPlayerReaction => {
                self.reputation_lane.extend(
                    reaction_guids(&self.shared.borrow())
                        .into_iter()
                        .map(|g| (super::group::stamp(), ReputationNotice::Reaction(g))),
                );
            }
            ReputationDebt::TutorialReputation => self
                .reputation_lane
                .push((super::group::stamp(), ReputationNotice::Tutorial)),
            ReputationDebt::StandingChange { name, old, standing, .. } => {
                self.emit_reputation_delta(&name, old, standing);
            }
            ReputationDebt::StandingLine { name, rank, female, .. } => {
                self.emit_reputation_rank(&name, rank, female);
            }
            ReputationDebt::QuestLogRankMoved => {
                self.shared.borrow_mut().quest_log.note_faction_rank_move();
            }
            ReputationDebt::QuestGiverReask => {
                self.shared.borrow_mut().quest_statuses.bump_reask();
            }
            debt => {
                if !bindings.reputation_debt(&debt, self.world_ui.as_mut()) {
                    output.unbound_reputations.push(debt);
                }
            }
        })
    }

    pub(super) fn deliver_reputation_notice(&mut self, notice: ReputationNotice) {
        let Some(ui) = &mut self.world_ui else {
            return;
        };
        ui.script.hosted(&mut ui.host, |script| {
            benilla_ui::script::origin::within(
                benilla_ui::script::origin::Origin::Allowed("net::handlers::call"),
                || {
                    match notice {
                        ReputationNotice::Faction => script.fire_event("UPDATE_FACTION", vec![]),
                        ReputationNotice::Reaction(guid) => {
                            // The plate owner is still an explicit obligation, before the signal.
                            self.shared
                                .borrow_mut()
                                .actions
                                .push(HostAction::ReactionColour(guid));
                            for token in script.unit_tokens_of(guid) {
                                script.fire_event("UNIT_FACTION", vec![ScriptValue::Str(token)]);
                            }
                        }
                        ReputationNotice::Tutorial => super::host::trigger_tutorial(
                            script,
                            &self.shared,
                            super::tutorial::id::REPUTATION,
                        ),
                    }
                },
            );
        });
    }
}
