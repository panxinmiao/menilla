use super::*;
use crate::client::{ClientHost, NativeSession};
use benilla_ui::script::{
    CallTail, DeathAction, DeathQuery, ResSicknessLevelQuery, ScriptCall, live::LiveAsk,
};
use menilla_session::ClientCommand;

impl ClientHost {
    pub(in crate::client) fn death_read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        let s = self.shared.borrow();
        ask.answer(|_: &DeathQuery| Some(state(&s, &self.catalogs)))
            || ask.answer(|_: &ResSicknessLevelQuery| {
                player(&s).map(|p| p.fields.unit_level().unwrap_or(0))
            })
            || ask.answer(|_: &benilla_ui::script::AreaSpiritHealerSecsQuery| {
                Some(s.death.area.seconds(Instant::now()))
            })
    }
    pub(in crate::client) fn death_call(
        &mut self,
        script: &mut UiScript,
        action: DeathAction,
    ) -> Option<CallTail> {
        match action {
            DeathAction::Repop => self.death_repop(),
            DeathAction::RetrieveCorpse => {
                let s = self.shared.borrow();
                let _ = s.commands.send(ClientCommand::ReclaimCorpse {
                    corpse: s.death.corpse_guid.unwrap_or(0),
                });
            }
            DeathAction::AcceptResurrect | DeathAction::DeclineResurrect => {
                let mut s = self.shared.borrow_mut();
                if held_player(&s).is_some() {
                    if let Some(offer) = s.death.resurrect.take() {
                        let _ = s.commands.send(ClientCommand::ResurrectResponse {
                            caster: offer.caster,
                            accept: action == DeathAction::AcceptResurrect,
                        });
                    }
                }
            }
            DeathAction::AcceptXpLoss => {
                let s = self.shared.borrow();
                if held_player(&s).is_some_and(|p| p.fields.player_is_ghost()) {
                    if let Some(npc) = s.death.spirit_healer.filter(|g| healer_in_range(&s, *g)) {
                        let _ = s.commands.send(ClientCommand::SpiritHealerActivate { npc });
                    }
                }
            }
            DeathAction::AcceptAreaSpiritHeal => {
                self.death_scan_here(script);
                let s = self.shared.borrow();
                if let Some(healer) = s.death.area.healer {
                    let _ = s
                        .commands
                        .send(ClientCommand::AreaSpiritHealerQueue { healer });
                }
            }
            DeathAction::UseSoulstone { may_cast } => {
                let res = {
                    let s = self.shared.borrow();
                    held_player(&s).and_then(|p| self_res(&s, &self.catalogs, &p.fields))
                };
                let Some(SelfRes::Item {
                    bag,
                    slot,
                    guid,
                    entry,
                    ..
                }) = res
                else {
                    if res.is_some() {
                        let _ = self.shared.borrow().commands.send(ClientCommand::SelfRes);
                    }
                    return None;
                };
                // CancelCast(1,1,0x1c), with all listeners complete before using the stone.
                {
                    let mut s = self.shared.borrow_mut();
                    let me = s.objects.active_player();
                    let commands = s.commands.clone();
                    s.spell_state.cancel_reaping(
                        true,
                        true,
                        0x1c,
                        self.catalogs.spells.as_ref().map(|c| &c.catalog),
                        me,
                        &commands,
                    );
                }
                self.finish_casts(script);
                if script.item_locked(guid) {
                    return None;
                }
                let it = {
                    let s = self.shared.borrow();
                    let t = s.casting_items.template(entry, guid, Ask::Read);
                    crate::client::item_use::ItemUse {
                        guid: Some(guid),
                        bag_index: bag,
                        slot,
                        entry,
                        start_quest: t.map_or(0, |t| t.start_quest),
                        spell_index: t.and_then(|t| t.use_spell_index()).unwrap_or(0),
                        use_spell: t.and_then(|t| t.use_spell).map(|u| u.spell_id),
                        on_object: None,
                        is_charter: false,
                    }
                };
                return self.use_item_here(script, it, false, may_cast, false);
            }
        }
        None
    }
    pub(in crate::client) fn death_repop(&self) {
        let s = self.shared.borrow();
        if held_player(&s).is_some_and(|p| p.fields.is_dead_or_ghost()) {
            let _ = s.commands.send(ClientCommand::RepopRequest);
        }
    }
    /// OnDied's first own-player leg, ahead of SetSelection and all its listeners.
    pub(in crate::client) fn death_arm_release_here(&mut self) {
        let mut s = self.shared.borrow_mut();
        if let Some(timer) = held_player(&s).map(|p| p.fields.player_release_timer_running()) {
            s.death.release = if timer {
                ReleaseTimer::At(now(&s) + 360.)
            } else {
                ReleaseTimer::Off
            };
        }
    }
    /// Own death after cast cancellation: only a taxi body auto-releases here.
    pub(in crate::client) fn death_taxi_repop_here(&self) {
        let s = self.shared.borrow();
        if held_player(&s)
            .is_some_and(|p| p.fields.unit_flags() & 0x10_0000 != 0 && p.fields.is_dead_or_ghost())
        {
            let _ = s.commands.send(ClientCommand::RepopRequest);
        }
    }
    /// PresentUnitDeath's tail (also arrival's final signal), after the death chat line.
    pub(in crate::client) fn death_signal_here(&mut self, script: &mut UiScript) {
        let dead =
            player(&self.shared.borrow()).map(|p| p.fields.unit_health().unwrap_or(0) as i32 <= 0);
        if let Some(dead) = dead {
            script.fire_event(if dead { "PLAYER_DEAD" } else { "PLAYER_ALIVE" }, vec![]);
            script.signal_point(self);
            if dead {
                script.clear_cursor_payload();
                script.signal_point(self);
            }
        }
    }
    pub(in crate::client) fn death_notice_here(&mut self, script: &mut UiScript, notice: Notice) {
        match notice {
            Notice::GhostEdge(ghost) => {
                if !ghost {
                    let change = self.shared.borrow_mut().death.area.set(None);
                    self.death_healer_change_here(script, change);
                }
                self.death_notice_here(script, Notice::Ghost(ghost));
                let notice = self.shared.borrow_mut().death.reset_corpse();
                if let Some(notice) = notice {
                    self.death_notice_here(script, notice);
                }
                if held_player(&self.shared.borrow()).is_some_and(|p| p.fields.player_is_ghost()) {
                    let _ = self
                        .shared
                        .borrow()
                        .commands
                        .send(ClientCommand::CorpseQuery);
                }
            }
            Notice::Ghost(true) => super::super::host::trigger_tutorial(
                script,
                &self.shared,
                super::super::tutorial::id::DEATH,
            ),
            Notice::Ghost(false) => script.fire_event("PLAYER_UNGHOST", vec![]),
            Notice::Aura(action) => self.aura_action_here(script, action),
            notice => notice.fire(script),
        }
        script.signal_point(self);
    }
    /// Before PLAYER_ENTERING_WORLD, only for actual arrival (not ReloadUI).
    pub(in crate::client) fn death_arrival_ghost_here(&mut self, script: &mut UiScript) {
        let ghost = player(&self.shared.borrow()).map(|p| p.fields.player_is_ghost());
        if let Some(ghost) = ghost {
            self.death_notice_here(script, Notice::Ghost(ghost));
        }
    }
    /// Cascade tail, including ReloadUI: clear corpse/range, ask a ghost, repop a dead body.
    pub(in crate::client) fn death_world_enter_here(&mut self, script: &mut UiScript) {
        let notice = self.shared.borrow_mut().death.reset_corpse();
        if let Some(notice) = notice {
            self.death_notice_here(script, notice);
        }
        self.death_world_enter_send();
    }
    pub(in crate::client) fn death_world_enter_without_vm(&mut self) {
        self.shared.borrow_mut().death.reset_corpse();
        self.death_world_enter_send();
    }
    fn death_world_enter_send(&self) {
        let s = self.shared.borrow();
        if let Some(p) = held_player(&s) {
            if p.fields.player_is_ghost() {
                let _ = s.commands.send(ClientCommand::CorpseQuery);
            }
            if p.fields.unit_is_dead() {
                let _ = s.commands.send(ClientCommand::RepopRequest);
            }
        }
    }
    pub(in crate::client) fn death_ask_healer_here(&mut self, script: &mut UiScript, npc: u64) {
        let notice = self.death_ask_healer(npc);
        if let Some(notice) = notice {
            self.death_notice_here(script, notice);
        }
    }
    pub(in crate::client) fn death_ask_healer(&self, npc: u64) -> Option<Notice> {
        let mut s = self.shared.borrow_mut();
        let next = held_player(&s)
            .filter(|p| p.fields.player_is_ghost())?
            .fields
            .player_next_level_xp()
            .unwrap_or(0);
        if !s.objects.object(npc).is_some_and(|r| r.is_unit()) || !healer_in_range(&s, npc) {
            return None;
        }
        s.death.spirit_healer = Some(npc);
        Some(Notice::XpLoss((f64::from(next) * 0.05) as i64))
    }
    pub(in crate::client) fn death_click_guide_here(&mut self, script: &mut UiScript, guid: u64) {
        let changes = {
            let mut s = self.shared.borrow_mut();
            vec![s.death.area.set(None), s.death.area.set(Some(guid))]
        };
        for change in changes {
            self.death_healer_change_here(script, change);
        }
    }
    fn death_healer_change_here(&mut self, script: &mut UiScript, change: HealerChange) {
        if change.cancel {
            self.aura_call(
                script,
                &ScriptCall::Aura(benilla_ui::script::AuraCall::Cancel(AREA_AURA)),
            );
        }
        if let Some(healer) = change.query {
            let _ = self
                .shared
                .borrow()
                .commands
                .send(ClientCommand::AreaSpiritHealerQuery { healer });
        }
    }
    fn death_scan_here(&mut self, script: &mut UiScript) {
        let changes = scan_spirit(&mut self.shared.borrow_mut(), &self.catalogs);
        for change in changes {
            self.death_healer_change_here(script, change);
        }
    }
}
impl NativeSession {
    /// Source Update's InWorldGated AND ingame_ui_up: PendingEntryUiLoad is
    /// absent and the session is InWorld. A loading cover alone is not that gate.
    pub(crate) fn death_after_pick(&mut self) {
        if self.state == crate::client::ClientState::InWorld
            && !self.pending_entry_load
            && self.world_ui.is_some()
        {
            self.death_frame();
        }
    }
    /// Actual map publication, after the leaving-world sweep/Objects cut.
    pub(in crate::client) fn death_world_load(&mut self, map: u32) {
        self.shared.borrow_mut().death.map = Some(map);
    }
    pub(in crate::client) fn death_ui_init(&mut self) {
        self.shared.borrow_mut().death.release = ReleaseTimer::Unset;
    }
    /// UI shutdown's WDB callback tail (logout and ReloadUI), not NEW_WORLD.
    /// The offer survives this free, as do the ordinary session death timers.
    pub(in crate::client) fn death_free_store_callbacks(&mut self) {
        self.shared.borrow_mut().death.free_store_callbacks();
    }
    /// OnExit(InWorld), after the UI shutdown listeners and callback free.
    /// A cross-map worldport and ReloadUI stay InWorld and do not take this leg.
    pub(in crate::client) fn death_session_clear(&mut self) {
        self.shared.borrow_mut().death.area = AreaSpiritHealer::default();
    }
    /// World-frame tail after picking; source no-body corpse poll does not clear the latch.
    pub(in crate::client) fn death_frame(&mut self) {
        if self.world_ui.is_none() {
            return;
        }
        let corpse = {
            let mut s = self.shared.borrow_mut();
            player(&s)
                .and_then(position)
                .map(|here| {
                    let inside = s.death.corpse.as_ref().is_some_and(|p| {
                        s.death.map == u32::try_from(p.display_map).ok()
                            && distance_squared(p.position, here) <= CORPSE_RANGE_SQ
                    });
                    if s.death.corpse_in_range == inside {
                        None
                    } else {
                        s.death.corpse_in_range = inside;
                        Some(if inside {
                            s.death.corpse_signal()
                        } else {
                            Notice::Signal("CORPSE_OUT_OF_RANGE")
                        })
                    }
                })
                .flatten()
        };
        if let Some(ui) = &mut self.world_ui {
            ui.script.host_out(|script| {
                if let Some(notice) = corpse {
                    ui.host.death_notice_here(script, notice);
                }
                ui.host.death_scan_here(script);
            });
        }
    }
    pub(in crate::client) fn deliver_death_notice(&mut self, notice: Notice) {
        if let Some(ui) = &mut self.world_ui {
            ui.script
                .host_out(|script| ui.host.death_notice_here(script, notice));
        } else if let Notice::Aura(action) = notice {
            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                .aura_action_without_vm(action);
        } else if let Notice::GhostEdge(ghost) = notice {
            let mut host = ClientHost::new(self.shared.clone(), self.catalogs.clone());
            if !ghost {
                let change = self.shared.borrow_mut().death.area.set(None);
                for notice in host.death_healer_changes_packet(vec![change]) {
                    if let Notice::Aura(action) = notice {
                        host.aura_action_without_vm(action);
                    }
                }
            }
            let mut s = self.shared.borrow_mut();
            s.death.reset_corpse();
            if held_player(&s).is_some_and(|p| p.fields.player_is_ghost()) {
                let _ = s.commands.send(ClientCommand::CorpseQuery);
            }
        }
    }
}
