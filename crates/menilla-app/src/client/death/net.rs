use super::*;
use crate::client::{
    ClientHost, HostAction, NativeSession,
    auras::{AuraCancel, CancelEffect, CancelGate},
};
use benilla_protocol::{SessionEvent, messages::MoveMode};
use menilla_session::ClientCommand;

impl ClientHost {
    /// Common AuraCancel kernel: packet sends/state commit here, only its VM tail
    /// waits in the same source notice lane as the owning packet's other signals.
    fn death_cancel_area_packet(&mut self) -> Vec<Notice> {
        let mut effects = Vec::new();
        {
            let s = self.shared.borrow();
            AuraCancel {
                objects: &s.objects,
                catalog: self.catalogs.spells.as_ref().map(|c| &c.catalog),
                commands: &s.commands,
            }
            .end_on_player(AREA_AURA, |effect| effects.push(effect));
        }
        let mut notices = Vec::new();
        for effect in effects {
            if let Some(action) = self.aura_effect_book(effect) {
                if matches!(
                    action,
                    crate::client::aura_host::AuraHostAction::PrecastTail { .. }
                ) {
                    notices.push(Notice::Aura(action));
                } else {
                    self.shared
                        .borrow_mut()
                        .actions
                        .push(HostAction::Aura(action));
                }
            }
        }
        let mut effects = Vec::new();
        let gate = {
            let s = self.shared.borrow();
            AuraCancel {
                objects: &s.objects,
                catalog: self.catalogs.spells.as_ref().map(|c| &c.catalog),
                commands: &s.commands,
            }
            .passes_far_sight(
                AREA_AURA,
                |player| Some(s.far_sight.update(player.farsight, &s.objects, &s.commands)),
                |effect| effects.push(effect),
            )
        };
        for effect in effects {
            if let Some(action) = self.aura_effect_book(effect) {
                self.shared
                    .borrow_mut()
                    .actions
                    .push(HostAction::Aura(action));
            }
        }
        if let CancelGate::Pass {
            spirit_healer_event,
        } = gate
        {
            let mut failed = false;
            {
                let s = self.shared.borrow();
                AuraCancel {
                    objects: &s.objects,
                    catalog: self.catalogs.spells.as_ref().map(|c| &c.catalog),
                    commands: &s.commands,
                }
                .send(AREA_AURA, |effect| {
                    failed |= matches!(effect, CancelEffect::SendFailed { .. })
                });
            }
            if failed {
                self.shared
                    .borrow_mut()
                    .errors
                    .push("The world command owner closed".into());
            }
            if spirit_healer_event {
                notices.push(Notice::Signal("AREA_SPIRIT_HEALER_OUT_OF_RANGE"));
            }
        }
        notices
    }
    pub(super) fn death_healer_changes_packet(
        &mut self,
        changes: Vec<HealerChange>,
    ) -> Vec<Notice> {
        let mut notices = Vec::new();
        for change in changes {
            if change.cancel {
                notices.extend(self.death_cancel_area_packet());
            }
            if let Some(healer) = change.query {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::AreaSpiritHealerQuery { healer });
            }
        }
        notices
    }
}
impl NativeSession {
    pub(in crate::client) fn death_net_event(&mut self, event: &SessionEvent) -> bool {
        let mut notices = Vec::new();
        match event {
            SessionEvent::Connected { .. } => self.shared.borrow_mut().death.connected = true,
            SessionEvent::Disconnected { .. } | SessionEvent::LoggedOut => {
                let mut s = self.shared.borrow_mut();
                // DeathNet/DeathLatches clear at this packet. AreaSpiritHealer
                // is a separate source resource: retain it through PLAYER_LOGOUT
                // and saved-variable callbacks until SessionEnd::Clears.
                let area = std::mem::take(&mut s.death.area);
                s.death = DeathState::default();
                s.death.area = area;
            }
            SessionEvent::ObjectCreate {
                guid,
                kind: benilla_protocol::EntityKind::Corpse,
                fields,
                ..
            } => {
                let mut s = self.shared.borrow_mut();
                if fields.corpse_owner() == s.objects.self_guid() && !fields.corpse_is_bones() {
                    s.death.corpse_guid = Some(*guid);
                }
                return false;
            }
            SessionEvent::ObjectValues { guid, fields } => {
                let mut s = self.shared.borrow_mut();
                if let Some(flags) = fields.corpse_flags_present() {
                    let mine = fields.corpse_owner() == s.objects.self_guid()
                        || s.death.corpse_guid == Some(*guid);
                    if mine {
                        if flags & 1 != 0 {
                            if s.death.corpse_guid == Some(*guid) {
                                s.death.corpse_guid = None;
                            }
                        } else if fields.corpse_owner() == s.objects.self_guid() {
                            s.death.corpse_guid = Some(*guid);
                        }
                    }
                }
                return false;
            }
            SessionEvent::ObjectDestroyed(guid) => {
                let mut s = self.shared.borrow_mut();
                if s.death.corpse_guid == Some(*guid) {
                    s.death.corpse_guid = None;
                }
                return false;
            }
            SessionEvent::CorpseQuery {
                found,
                display_map,
                position,
                corpse_map,
            } => {
                let mut s = self.shared.borrow_mut();
                if *found && held_player(&s).is_some_and(|p| p.fields.player_is_ghost()) {
                    s.death.corpse = Some(CorpsePoint {
                        display_map: *display_map,
                        position: *position,
                        corpse_map: *corpse_map,
                    });
                } else if let Some(notice) = s.death.reset_corpse() {
                    notices.push(notice);
                }
            }
            SessionEvent::CorpseReclaimDelay { delay_ms } => {
                let mut s = self.shared.borrow_mut();
                s.death.reclaim_at = Some(now(&s) + f64::from(*delay_ms) / 1000.);
                if s.death.corpse_in_range {
                    notices.push(s.death.corpse_signal());
                }
            }
            SessionEvent::ResurrectRequest {
                caster,
                name,
                sickness,
                has_timer,
            } => {
                let mut s = self.shared.borrow_mut();
                s.death.resurrect = Some(ResurrectOffer {
                    caster: *caster,
                    name: name.clone(),
                    sickness: *sickness,
                    has_timer: *has_timer,
                    waits_name: false,
                });
                if held_player(&s).is_some() {
                    let named = if name.is_empty() {
                        s.names
                            .resolve_player(*caster, Ask::Event(&s.commands))
                            .map(str::to_owned)
                    } else {
                        Some(name.clone())
                    };
                    if let Some(name) = named {
                        if !name.is_empty()
                            && held_player(&s).is_some_and(|p| p.fields.is_dead_or_ghost())
                        {
                            notices.push(Notice::Resurrect(name));
                        }
                    } else {
                        s.death.resurrect.as_mut().unwrap().waits_name = true;
                    }
                }
            }
            SessionEvent::SpiritHealerConfirm { npc } => {
                if let Some(notice) = ClientHost::new(self.shared.clone(), self.catalogs.clone())
                    .death_ask_healer(*npc)
                {
                    notices.push(notice);
                }
            }
            SessionEvent::AreaSpiritHealerTime { healer, ms } => {
                let changes = scan_spirit(&mut self.shared.borrow_mut(), &self.catalogs);
                notices.extend(
                    ClientHost::new(self.shared.clone(), self.catalogs.clone())
                        .death_healer_changes_packet(changes),
                );
                if self
                    .shared
                    .borrow_mut()
                    .death
                    .area
                    .on_time(*healer, *ms, Instant::now())
                {
                    notices.push(Notice::Signal("AREA_SPIRIT_HEALER_IN_RANGE"));
                }
            }
            SessionEvent::MoveMode {
                guid, mode, apply, ..
            } => {
                let mut s = self.shared.borrow_mut();
                if s.objects.self_guid() == Some(*guid) && *mode == MoveMode::WaterWalk {
                    s.death.water_walk = *apply;
                }
                return false; // the existing controller remains the one mode/ack owner
            }
            SessionEvent::PlayerSkinned { free_repop } => notices.push(Notice::Skinned(*free_repop)),
            SessionEvent::DurabilityDamageDeath => {
                self.shared
                    .borrow_mut()
                    .actions
                    .push(HostAction::CombatLog(event.clone()));
            }
            _ => return false,
        }
        for notice in notices {
            self.item_lane.push((
                crate::client::group::stamp(),
                crate::client::relation_host::PacketNotice::Death(notice),
            ));
        }
        true
    }
    /// Names::net's direct DialogsAnswered call, including refusal/empty answers.
    pub(in crate::client) fn death_name_answered(&mut self, guid: u64) -> bool {
        let (matched, notice) = {
            let mut s = self.shared.borrow_mut();
            let matched = s
                .death
                .resurrect
                .as_ref()
                .is_some_and(|o| o.waits_name && o.caster == guid);
            if !matched {
                return false;
            }
            let name = s
                .names
                .resolve_player(guid, Ask::Read)
                .filter(|n| !n.is_empty())
                .map(str::to_owned);
            let notice = if let Some(name) = name {
                let offer = s.death.resurrect.as_mut().unwrap();
                offer.waits_name = false;
                held_player(&s)
                    .filter(|p| p.fields.is_dead_or_ghost())
                    .map(|_| Notice::Resurrect(name))
            } else {
                s.death.resurrect = None;
                None
            };
            (matched, notice)
        };
        if let Some(notice) = notice {
            self.item_lane.push((
                crate::client::group::stamp(),
                crate::client::relation_host::PacketNotice::Death(notice),
            ));
        }
        matched
    }
}
