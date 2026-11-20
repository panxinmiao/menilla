//! Pinned631 gossip packets and synchronous stock Lua verbs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{gossip, npc_text, query_cache::Ask, ClientHost};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{
    live::LiveAsk, GossipCall, GossipQuery, ScriptCall, ScriptValue, UiScript,
};
use menilla_session::ClientCommand;

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::GossipMenu { .. }
            | SessionEvent::NpcGreeting { .. }
            | SessionEvent::GossipComplete
            | SessionEvent::NewTaxiPath
    )
}
impl ClientHost {
    pub(super) fn gossip_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &GossipQuery| Some(gossip::menu(&self.shared.borrow().gossip)))
    }
    pub(super) fn gossip_close_here(&mut self, script: &mut UiScript) {
        let Some(npc) = self.shared.borrow().gossip.npc else {
            return;
        };
        if self.release_interaction_here(script, npc, true) {
            self.gossip_close_here(script);
        }
        self.shared.borrow_mut().gossip.npc = None;
        script.fire_event("GOSSIP_CLOSED", vec![]);
        script.signal_point(self);
    }
    pub(super) fn gossip_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        let ScriptCall::Gossip(call) = call else {
            return false;
        };
        match call {
            GossipCall::Close => self.gossip_close_here(script),
            GossipCall::Option { index, code } => {
                let choice = {
                    let s = self.shared.borrow();
                    let slot = index.wrapping_sub(1);
                    if s.gossip.text_pending() || slot >= 16 {
                        return true;
                    }
                    s.gossip
                        .options
                        .get(slot as usize)
                        .filter(|o| o.index != u32::MAX)
                        .map(|o| (s.gossip.npc.unwrap_or(0), o.index, o.coded))
                };
                let Some((guid, option, coded)) = choice else {
                    return true;
                };
                if coded && code.is_none() {
                    script.fire_event(
                        "GOSSIP_ENTER_CODE",
                        vec![ScriptValue::Int(i64::from(*index))],
                    );
                    script.signal_point(self);
                    return true;
                }
                let mut s = self.shared.borrow_mut();
                let _ = s.commands.send(ClientCommand::GossipSelectOption {
                    guid,
                    option,
                    code: code.clone().filter(|_| coded),
                });
                s.gossip.reset_slots();
                drop(s);
                script.reset_gossip_slots();
            }
            GossipCall::Quest { active, index } => {
                let s = self.shared.borrow();
                let row = s
                    .gossip
                    .quests
                    .iter()
                    .take_while(|q| q.0 != 0)
                    .filter(|q| gossip::row_is_active(q.1) == *active)
                    .nth(index.wrapping_sub(1) as usize);
                let Some(&(quest, icon, _, _)) = row else {
                    return true;
                };
                if s.objects.active_player().is_none() {
                    return true;
                }
                let npc = s.gossip.npc.unwrap_or(0);
                let command = if *active || gossip::row_is_one_click(icon) {
                    ClientCommand::QuestgiverComplete { npc, quest }
                } else {
                    ClientCommand::QuestgiverQuery { npc, quest }
                };
                let _ = s.commands.send(command);
            }
        }
        true
    }
    /// This runs at the packet's place, after cache filing and before the next
    /// packet can replace the cells its stock listeners read.
    pub(super) fn gossip_event_here(
        &mut self,
        script: &mut UiScript,
        event: &SessionEvent,
    ) -> bool {
        match event {
            SessionEvent::GossipMenu {
                npc,
                text_id,
                options,
                quests,
            } => {
                if self.shared.borrow().gossip.npc != Some(*npc) {
                    self.register_interaction_here(script, *npc);
                }
                let mut s = self.shared.borrow_mut();
                let gender = s
                    .objects
                    .object(*npc)
                    .and_then(|r| r.fields.unit_gender())
                    .unwrap_or(0);
                if s.gossip
                    .open_menu(*npc, *text_id, options.clone(), quests.clone(), gender)
                {
                    let _ = s.commands.send(ClientCommand::NpcTextQuery {
                        text_id: *text_id,
                        guid: *npc,
                    });
                }
            }
            SessionEvent::NpcGreeting { text_id, blocks } => {
                let mut s = self.shared.borrow_mut();
                let gender = s
                    .gossip
                    .npc
                    .and_then(|g| s.objects.object(g))
                    .and_then(|r| r.fields.unit_gender())
                    .unwrap_or(0);
                s.gossip.text_arrived(*text_id, blocks.clone(), gender);
            }
            SessionEvent::GossipComplete => {
                self.gossip_close_here(script);
                return true;
            }
            SessionEvent::NewTaxiPath => {
                // ui_taxi/net.rs: show the source line and sound before closing
                // the gossip menu. With no open menu the line still fires.
                super::host::display_key(script, &self.shared, "ERR_NEWTAXIPATH");
                script.signal_point(self);
                self.gossip_close_here(script);
                return true;
            }
            _ => return false,
        }
        self.show_gossip_drawn(script);
        true
    }
    fn show_gossip_drawn(&mut self, script: &mut UiScript) {
        let show =
            {
                let mut s = self.shared.borrow_mut();
                let Some(npc) = s.gossip.npc.filter(|g| {
                    s.objects.active_player().is_some() && s.objects.object(*g).is_some()
                }) else {
                    s.gossip.take_drawn();
                    s.gossip.take_missing_text();
                    return;
                };
                s.gossip.take_drawn().map(|raw| {
                    let player = s
                        .objects
                        .active_player()
                        .and_then(|g| s.objects.object(g).map(|r| (g, &r.fields)));
                    let subject = player.and_then(|(guid, f)| {
                        Some(npc_text::Subject {
                            name: s.names.resolve_player(guid, Ask::Read)?.to_owned(),
                            race: self
                                .catalogs
                                .races
                                .as_ref()
                                .and_then(|r| r.names(u32::from(f.unit_race().unwrap_or(0))))
                                .map_or_else(String::new, |(n, _)| n.to_owned()),
                            class: self
                                .catalogs
                                .classes
                                .name(u32::from(f.unit_class().unwrap_or(0)))
                                .unwrap_or_default()
                                .to_owned(),
                            gender: f.unit_gender().unwrap_or(0),
                            player: true,
                        })
                    });
                    let text = npc_text::substitute(
                        &raw,
                        &npc_text::MacroContext {
                            subject: subject.as_ref(),
                            states: &s.world_states,
                        },
                    );
                    s.gossip.text = text;
                    npc
                })
            };
        if let Some(npc) = show {
            {
                let s = self.shared.borrow();
                if let Some(object) = s.objects.object(npc) {
                    let _ =
                        s.names
                            .resolve_unit(npc, Some(&object.fields), Ask::Event(&s.commands));
                }
            }
            script.set_gossip(Some(gossip::menu(&self.shared.borrow().gossip)));
            script.fire_event("GOSSIP_SHOW", vec![]);
            script.signal_point(self);
        }
        let missing = self.shared.borrow_mut().gossip.take_missing_text();
        if missing {
            self.gossip_close_here(script);
        }
    }
    pub(super) fn gossip_event_without_vm(&mut self, event: &SessionEvent) -> bool {
        match event {
            SessionEvent::GossipMenu {
                npc,
                text_id,
                options,
                quests,
            } => {
                if self.shared.borrow().gossip.npc != Some(*npc) {
                    self.register_interaction_without_vm(*npc);
                }
                let mut s = self.shared.borrow_mut();
                let gender = s
                    .objects
                    .object(*npc)
                    .and_then(|r| r.fields.unit_gender())
                    .unwrap_or(0);
                if s.gossip
                    .open_menu(*npc, *text_id, options.clone(), quests.clone(), gender)
                {
                    let _ = s.commands.send(ClientCommand::NpcTextQuery {
                        text_id: *text_id,
                        guid: *npc,
                    });
                }
            }
            SessionEvent::NpcGreeting { text_id, blocks } => {
                let mut s = self.shared.borrow_mut();
                let gender = s
                    .gossip
                    .npc
                    .and_then(|g| s.objects.object(g))
                    .and_then(|r| r.fields.unit_gender())
                    .unwrap_or(0);
                s.gossip.text_arrived(*text_id, blocks.clone(), gender);
            }
            SessionEvent::GossipComplete | SessionEvent::NewTaxiPath => {
                self.gossip_close_without_vm();
                return true;
            }
            _ => return false,
        }
        let mut s = self.shared.borrow_mut();
        if !s
            .gossip
            .npc
            .is_some_and(|g| s.objects.active_player().is_some() && s.objects.object(g).is_some())
        {
            s.gossip.take_drawn();
            s.gossip.take_missing_text();
            return true;
        }
        // No interface hears the show. Drawn text is still engine state, as the
        // source handler expands it even while the UI lane has no receiver.
        if let Some(raw) = s.gossip.take_drawn() {
            let player = s
                .objects
                .active_player()
                .and_then(|g| s.objects.object(g).map(|r| (g, &r.fields)));
            let subject = player.and_then(|(guid, f)| {
                Some(npc_text::Subject {
                    name: s.names.resolve_player(guid, Ask::Read)?.to_owned(),
                    race: self
                        .catalogs
                        .races
                        .as_ref()
                        .and_then(|r| r.names(u32::from(f.unit_race().unwrap_or(0))))
                        .map_or_else(String::new, |(n, _)| n.to_owned()),
                    class: self
                        .catalogs
                        .classes
                        .name(u32::from(f.unit_class().unwrap_or(0)))
                        .unwrap_or_default()
                        .to_owned(),
                    gender: f.unit_gender().unwrap_or(0),
                    player: true,
                })
            });
            if s.gossip
                .npc
                .is_some_and(|g| player.is_some() && s.objects.object(g).is_some())
            {
                s.gossip.text = npc_text::substitute(
                    &raw,
                    &npc_text::MacroContext {
                        subject: subject.as_ref(),
                        states: &s.world_states,
                    },
                );
                if let Some(npc) = s.gossip.npc {
                    if let Some(object) = s.objects.object(npc) {
                        let _ = s.names.resolve_unit(
                            npc,
                            Some(&object.fields),
                            Ask::Event(&s.commands),
                        );
                    }
                }
            }
        }
        let missing = s.gossip.take_missing_text();
        drop(s);
        if missing {
            self.gossip_close_without_vm();
        }
        true
    }
}
