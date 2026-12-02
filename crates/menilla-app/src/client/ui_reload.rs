//! Pinned631 UI-only shutdown and deferred ReloadUI request.
//! The object manager, transport, account-data arbitration and world clocks stay
//! with their existing owners; only engine state held by the dying VM is folded.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{
    merchant, relation_host, AttackDebt, ClientHost, ClientState, GroupEffect, HostAction,
    NativeSession, SelectionBoundary, SessionFrame, WorldHost,
};
use benilla_ui::script::{
    origin::{within, Origin},
    ReadyCheckState, ScriptCall, SessionRequest, TokenFlagsCarry, UiScript,
};
use menilla_session::ClientCommand;

/// `0xb4b3f4`: a flag, never a second session or an immediate VM replacement.
#[derive(Default)]
pub(super) struct ReloadUiPending(bool);

/// Engine-backed cells which the source keeps across `0x490bd0`/`UI_Init`.
/// This value exists only between the two VMs, rather than owning live state.
pub(super) struct ReloadCarry {
    european_numbers: bool,
    ready_check: ReadyCheckState,
    raid_selection: u64,
    token_flags: TokenFlagsCarry,
    lfg: benilla_ui::script::LfgStore,
    guild: benilla_ui::script::GuildCells,
    trade_skill_repeat_count: u32,
}
impl ReloadCarry {
    pub(super) fn seed(self, script: &mut UiScript) {
        // Client global 0xcf4d24 outlives the Lua state (lifecycle::new_vm).
        script.set_european_numbers(self.european_numbers);
        script.seed_ready_check(self.ready_check);
        script.seed_raid_selection(self.raid_selection);
        script.seat_token_flags(self.token_flags);
        script.seed_lfg_store(self.lfg);
        script.seed_guild_cells(self.guild);
        script.seed_trade_skill_repeat_count(self.trade_skill_repeat_count);
    }
}

impl ClientHost {
    pub(super) fn ui_reload_call(&mut self, call: &ScriptCall) -> bool {
        if !matches!(call, ScriptCall::Session(SessionRequest::ReloadUi)) {
            return false;
        }
        // benilla-ui applies the original input-event gate before submitting.
        // `0x491380` only arms the flag; the calling Lua frame must return first.
        self.shared.borrow_mut().reload_ui.0 = true;
        true
    }
}

impl NativeSession {
    /// `PreUpdate`, ahead of entry load and inbound world packets. A request
    /// raised by the current frame's Lua is consequently spent next frame.
    pub(super) fn run_pending_ui_reload(
        &mut self,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) -> anyhow::Result<()> {
        if !std::mem::take(&mut self.shared.borrow_mut().reload_ui.0)
            || self.state != ClientState::InWorld
        {
            return Ok(());
        }
        let Some(mut ui) = self.world_ui.take() else {
            // A parked Glue VM never overwrites world saved variables, and an
            // entry waiting for its cover retains that original load boundary.
            return Ok(());
        };
        ui.script.push_sound_suppression();
        within(
            Origin::Allowed("ui_script::lifecycle::close_ui_session"),
            || {
                // `0x490bdf` SetSelection(0,0), then `0x490be4` CancelTrade.
                // Selection's own host preserves charm, loot and signal order.
                ui.script.host_out(|script| {
                    ui.host.selection_call(script, &ScriptCall::ClearTarget);
                });
                let _ = self.io.commands.send(ClientCommand::CancelTrade);
                if self.shared.borrow().objects.active_player().is_some() {
                    ui.script.host_out(|script| ui.host.stop_auto_move_here(script));
                    bindings.cancel_ui_move_action(&mut ui);
                    if self.arrived {
                        ui.script.host_out(|s| ui.host.loot_leave_here(s));
                        ui.script.host_out(|s| ui.host.npc_world_leave_here(s));
                        if !bindings.before_world_leave(&mut ui) {
                            output.unbound_departures += 1;
                        }
                        // The sweep's trade leg repeats the shutdown head send.
                        let _ = self.io.commands.send(ClientCommand::CancelTrade);
                        ui.script.hosted(&mut ui.host, |script| {
                            super::logout::leave_cinematic_ui(script);
                            script.fire_event("PLAYER_LEAVING_WORLD", vec![])
                        });
                        ui.script.host_out(|s| ui.host.bank_world_leave_here(s));
                        ui.script.host_out(|s| ui.host.trade_world_leave(Some(s)));
                        if !bindings.after_world_leave(&mut ui) {
                            output.unbound_departures += 1;
                        }
                        self.arrived = false;
                    }
                }
                // The old VM and live descriptors remain lent through every
                // listener. No session-end clear belongs between these events.
                ui.script.hosted(&mut ui.host, |script| {
                    script.fire_event("PLAYER_LOGOUT", vec![])
                });
            },
        );
        self.shared.borrow_mut().chat_logs.record_shown_lines(&mut ui.script);
        output.errors.extend(self.interface_files.borrow_mut().save_layout(
            &mut ui.script,
            &mut self.account_files.borrow_mut(),
            std::time::Instant::now(),
            true,
        ));
        if let Err(error) = self.store.write_saved_variables(&ui.script) {
            output.errors.push(error.to_string());
        }
        output.errors.extend(super::stock_addons::save(
            &ui.script,
            &self.store,
            self.interface_files.borrow().identity(&ui.script),
        ));
        output
            .errors
            .extend(self.binding_readers.borrow_mut().drain(
                &mut ui.script,
                &mut self.account_data.borrow_mut(),
                &mut self.account_files.borrow_mut(),
            ));
        output.errors.extend(self.interface_files.borrow_mut().save_macros(
            &mut ui.script,
            &mut self.account_data.borrow_mut(),
            &mut self.account_files.borrow_mut(),
            true,
        ));
        if let Err(error) = super::chat::save(&self.shared, &self.chat_reader, &mut ui.script, true) {
            output.errors.push(format!("save chat settings: {error:#}"));
        }
        self.account_data
            .borrow_mut()
            .shut_down_ui(std::time::Instant::now());
        ui.script.pop_sound_suppression();
        self.free_ui_store_callbacks();
        self.shared.borrow_mut().players.clear();
        bindings.ui_shutdown();
        self.shared.borrow_mut().sync_cvars(&mut ui.script);
        ui.host.fold_quest_log_vm(&ui.script);
        self.shared
            .borrow_mut()
            .inventory
            .capture_vm_locks(&ui.script);
        let carry = ReloadCarry {
            european_numbers: ui.script.european_numbers(),
            ready_check: ui.script.take_ready_check(),
            raid_selection: ui.script.take_raid_selection(),
            token_flags: ui.script.take_token_flags(),
            lfg: ui.script.take_lfg_store(),
            guild: ui.script.take_guild_cells(),
            trade_skill_repeat_count: ui.script.trade_skill_repeat().1,
        };
        output.errors.extend(ui.errors);
        output.errors.extend(ui.script.errors());
        // Drop every old frame/global/upvalue before the new VM's first line.
        drop(ui.script);
        self.discard_portrait_updates();
        let facing = {
            let s = self.shared.borrow();
            s.objects
                .self_guid()
                .or(s.objects.active_player())
                .and_then(|g| s.objects.object(g))
                .and_then(|r| r.pose())
                .map_or(0., |p| p.orientation)
        };
        self.rebuild_camera_view_state(facing);
        bindings.reload_ui_camera(facing);
        self.install_world_seated(Some(carry))?;
        let active = self.shared.borrow().objects.active_player();
        if let Some(guid) = active {
            // Release only source command primaries/look metadata. The body,
            // mover/control state, active Entity and emit clock remain live.
            self.controller().borrow_mut().release_ui_primaries();
            self.shared.borrow_mut().click.disarm();
            if let Some(ui) = &mut self.world_ui {
                bindings.ui_reloaded(ui);
            }
            self.item_lane.push((
                super::group::stamp(),
                super::relation_host::PacketNotice::UiReload(guid),
            ));
            self.shared.borrow_mut().merchant.owe_world_reset();
        }
        Ok(())
    }

    /// The source WDB shutdown tail, shared by real UI shutdown roots. It
    /// frees interface callbacks without clearing answers, asks or engine work.
    pub(super) fn free_ui_store_callbacks(&mut self) {
        {
            let mut shared = self.shared.borrow_mut();
            shared.casting_items.free_store_callbacks();
            shared.dressup = None;
            shared.names.free_store_callbacks();
            shared.gameobjects.free_store_callbacks();
            shared.quest_log.free_store_callbacks();
            shared.quest_lines.free_store_callbacks();
            shared.quest_share.free_store_callbacks();
            shared.mail.free_callbacks();
            shared.loot.free_store_callbacks();
            shared.group.free_store_callbacks();
            shared.trade.free_store_callbacks();
            shared.battlefield.free_store_callbacks();
            shared.auction.free_callbacks();
            shared.guild.free_callbacks();
            shared.stable.free_callbacks();
            shared.world_services.free_callbacks();
        }
        self.death_free_store_callbacks();
    }

    /// The existing packet-place notice merge, also used by a reload's stamped
    /// arrival on a frame with no packet. No second UI queue owns its ordering.
    pub(super) fn drain_ui_notices(
        &mut self,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) {
        use relation_host::PacketNotice as N;
        let mut ordered: Vec<_> = std::mem::take(&mut self.group_lane)
            .into_iter()
            .map(|debt| (debt.at, N::Group(debt)))
            .collect();
        ordered.extend(
            std::mem::take(&mut self.selection_releases)
                .into_iter()
                .map(|(at, guid, died)| (at, N::Selection { guid, died })),
        );
        ordered.extend(
            std::mem::take(&mut self.name_lane)
                .into_iter()
                .map(|(at, n)| (at, N::Field(n))),
        );
        ordered.extend(
            std::mem::take(&mut self.reputation_lane)
                .into_iter()
                .map(|(at, n)| (at, N::Reputation(n))),
        );
        ordered.extend(
            std::mem::take(&mut self.attack_lane)
                .into_iter()
                .map(|(at, n)| (at, N::Attack(n))),
        );
        ordered.extend(
            std::mem::take(&mut self.combat_lane)
                .into_iter()
                .map(|(at, n)| (at, N::Combat(n))),
        );
        ordered.append(&mut self.item_lane);
        while self.world_message_ready() {
            let (at, message) = self.world_messages.pop_front().unwrap();
            ordered.push((at, N::WorldMessage(message)));
        }
        ordered.sort_by_key(|(at, _)| *at);
        for (at, debt) in ordered {
            if let Some(ui) = &mut self.world_ui {
                ui.script
                    .host_out(|script| ui.host.replay_cooldowns(script, Some(at)));
                ui.script
                    .host_out(|script| ui.host.signal_loot_until(script, Some(at)));
                ui.script
                    .host_out(|script| ui.host.sign_quest_log_until(script, Some(at)));
            }
            benilla_ui::script::origin::within(
                benilla_ui::script::origin::Origin::Allowed("net::handlers::call"),
                || match debt {
                    N::UiReload(guid) => {
                        let seated = self.shared.borrow().objects.active_player() == Some(guid);
                        if self.state == ClientState::InWorld && seated {
                            if !self.run_world_enter_cascade(guid, bindings, output) {
                                output.unbound_arrivals.push(guid);
                            }
                            self.arrived = true;
                        }
                    }
                    N::QuestGiver(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| {
                                ui.host.quest_giver_event_here(s, &event);
                            });
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .quest_giver_event_without_vm(&event);
                        }
                    }
                    N::Combat(n) => self.deliver_combat_notice(n),
                    N::Battlefield(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.battlefield_packet(Some(s), event));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .battlefield_packet(None, event);
                        }
                    }
                    N::BattlefieldName(guid) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.battlefield_name_answered(Some(s), guid));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .battlefield_name_answered(None, guid);
                        }
                    }
                    N::Guild(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.guild_packet(Some(s), event));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .guild_packet(None, event);
                        }
                    }
                    N::PetitionName(guid) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.petition_name_landed(Some(s), guid));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .petition_name_landed(None, guid);
                        }
                    }
                    N::Auction(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.auction_packet(Some(s), event));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .auction_packet(None, event);
                        }
                    }
                    N::Stable(notice) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.stable_notice(Some(s), notice));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .stable_notice(None, notice);
                        }
                    }
                    N::Bank(notice) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.bank_notice_here(s, notice));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .bank_notice_without_vm(notice);
                        }
                    }
                    N::Social(step) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.social_notice(s, step));
                        }
                    }
                    N::PlayerInteraction(notice) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.player_interaction_notice(Some(s), notice));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .player_interaction_notice(None, notice);
                        }
                    }
                    N::Trade(notice) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.trade_notice(Some(s), notice));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .trade_notice(None, notice);
                        }
                    }
                    N::Merchant(n) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script
                                .host_out(|s| ui.host.deliver_merchant_notice(s, n));
                        } else {
                            match n {
                                merchant::Notice::Open { vendor, items } => {
                                    ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                        .merchant_open_without_vm(vendor, items)
                                }
                                merchant::Notice::Unlock(guid) => {
                                    self.shared.borrow_mut().inventory.locks.remove(&guid);
                                }
                                merchant::Notice::Bought { entry, count } => {
                                    ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                        .quest_item_bought_without_vm(entry, count);
                                }
                                _ => {}
                            }
                        }
                    }
                    N::Mail(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| ui.host.mail_packet(Some(script), event));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .mail_packet(None, event);
                        }
                    }
                    N::ItemText(notice) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| ui.host.item_text_packet(Some(script), notice));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .item_text_packet(None, notice);
                        }
                    }
                    N::MailRecord(key, found) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| ui.host.mail_record(Some(script), key, found));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .mail_record(None, key, found);
                        }
                    }
                    N::Gossip(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| {
                                ui.host.gossip_event_here(s, &event);
                            });
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .gossip_event_without_vm(&event);
                        }
                    }
                    N::Taxi(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| ui.host.taxi_event(Some(script), &event));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .taxi_event(None, &event);
                        }
                    }
                    N::Binder(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| ui.host.binder_event(Some(script), &event));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .binder_event(None, &event);
                        }
                    }
                    N::Respec(question) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| ui.host.respec_event(Some(script), question));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .respec_event(None, question);
                        }
                    }
                    N::Trainer(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| ui.host.trainer_event(Some(script), event));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .trainer_event(None, event);
                        }
                    }
                    N::TrainerPass(count) => self.trainer_state_passes(count),
                    N::Professions { trade, craft } => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.profession_packet(s, trade, craft));
                        }
                    }
                    N::PetEvent(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| ui.host.pet_event(Some(script), event));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone()).pet_event(None, event);
                        }
                    }
                    N::Inventory(n) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script
                                .host_out(|script| ui.host.deliver_inventory_notice(script, n));
                        }
                    }
                    N::Death(n) => self.deliver_death_notice(n),
                    N::WorldMessage(message) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.hosted(&mut ui.host, |script| {
                                script.with_input_events(benilla_ui::script::InputEvents::NONE, |s| {
                                    message.fire(s, &self.shared);
                                });
                            });
                        }
                    }
                    N::WorldDialog(notice) => self.deliver_world_dialog(notice),
                    N::WorldService(event) => self.deliver_world_service(event),
                    N::Minimap(event) => self.deliver_minimap(event),
                    N::PlayedTime { total, level } => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.hosted(&mut ui.host, |script| {
                                script.fire_event(
                                    "TIME_PLAYED_MSG",
                                    vec![
                                        benilla_ui::script::ScriptValue::Int(i64::from(total)),
                                        benilla_ui::script::ScriptValue::Int(i64::from(level)),
                                    ],
                                );
                            });
                        }
                    }
                    N::LootEvent(event) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| {
                                ui.host.loot_event_here(script, &event);
                            });
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .loot_event_without_vm(&event);
                        }
                    }
                    N::Group(debt) => {
                        if let GroupEffect::Deselect { guid } = debt.effect {
                            if let Some(ui) = &mut self.world_ui {
                                ui.script
                                    .host_out(|script| ui.host.teardown_selection(script, guid));
                            }
                        } else {
                            self.deliver_group_debt(debt, bindings, output);
                        }
                    }
                    N::Selection { guid, died } => {
                        if died {
                            let mut shared = self.shared.borrow_mut();
                            shared.attack.died(guid);
                            shared.actions.push(HostAction::SelectionBoundary(
                                SelectionBoundary::DiedBeforeSelection { guid },
                            ));
                        }
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|script| {
                                if died {
                                    ui.host.died_selection(script, guid)
                                } else {
                                    ui.host.teardown_selection(script, guid)
                                }
                            });
                        }
                    }
                    N::Field(n) => self.deliver_field_notice(n, bindings, output),
                    N::Reputation(n) => self.deliver_reputation_notice(n),
                    N::Attack(AttackDebt::ServerStop) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.host_out(|s| ui.host.stop_attack_here(s));
                        } else {
                            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                                .stop_attack_without_vm();
                        }
                    }
                    N::Attack(AttackDebt::Error(key)) => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.hosted(&mut ui.host, |s| {
                                super::host::display_key(s, &self.shared, key)
                            });
                        }
                    }
                    N::Attack(AttackDebt::CombatEdge(engaged)) if self.world_ui.is_some() => {
                        if let Some(ui) = &mut self.world_ui {
                            ui.script.hosted(&mut ui.host, |s| {
                                s.fire_event(
                                    if engaged {
                                        "PLAYER_ENTER_COMBAT"
                                    } else {
                                        "PLAYER_LEAVE_COMBAT"
                                    },
                                    vec![],
                                )
                            });
                        }
                    }
                    N::Attack(debt) => self
                        .shared
                        .borrow_mut()
                        .actions
                        .push(HostAction::Attack(debt)),
                },
            );
        }
        if let Some(ui) = &mut self.world_ui {
            ui.script
                .host_out(|script| ui.host.replay_cooldowns(script, None));
            ui.script
                .host_out(|script| ui.host.signal_loot_until(script, None));
            ui.script
                .host_out(|script| ui.host.sign_quest_log_until(script, None));
        } else {
            self.shared.borrow_mut().quest_log.drop_events();
        }
    }

    /// `0x4908c0`: shared by self-arrival and UI_Init's live-player tail.
    /// Book/control/ghost arrival and post-cascade death/class work stay at the
    /// actual self-create site, so ReloadUI cannot claim the mover a second time.
    pub(super) fn run_world_enter_cascade(
        &mut self,
        guid: u64,
        bindings: &mut impl WorldHost,
        _output: &mut SessionFrame,
    ) -> bool {
        let Some(ui) = &mut self.world_ui else {
            return false;
        };
        ui.script.seat_player_guid(guid);
        within(Origin::Allowed("ui_world_enter::cascade"), || {
            ui.script.host_out(|script| {
                script.open_world_enter();
                ui.host.selection_call(script, &ScriptCall::ClearTarget);
            });
            ui.script
                .hosted(&mut ui.host, |s| s.fire_world_enter_events());
            ui.script.host_out(|script| {
                ui.host.combat_world_enter_action_bar(script);
                ui.host.aura_entry(script);
                ui.host.inventory_world_enter(script);
            });
            ui.script
                .hosted(&mut ui.host, |s| {
                    s.derive_macro_bindings(|_, _| true);
                    s.fire_world_enter_bags();
                });
            self.shared.borrow_mut().quest_giver.world_enter();
            ui.script.host_out(|s| ui.host.quest_log_world_enter(s));
            ui.script.host_out(|s| ui.host.merchant_world_enter(s));
            ui.script.host_out(|s| ui.host.trade_world_enter(s));
            ui.script.host_out(|s| ui.host.pet_world_enter(Some(s)));
            ui.script.host_out(|s| ui.host.mail_world_enter(Some(s)));
            ui.script.host_out(|s| ui.host.battlefield_world_enter(Some(s)));
            ui.host.world_services_enter();
            ui.script.host_out(|s| ui.host.minimap_world_enter(s));
            ui.script.host_out(|s| ui.host.auction_world_enter(s));
            self.shared.borrow_mut().professions.world_enter(&mut ui.script);
            ui.script.host_out(|s| ui.host.progression_world_enter(s));
            ui.script.host_out(|s| ui.host.stable_world_enter(s));
            // 0x4909d3 rebuilds reputation and selects the stock XP or max-level bar.
            ui.script
                .hosted(&mut ui.host, |s| s.fire_world_enter_rebuilds());
            let bound = bindings.after_world_enter_events(guid, ui);
            ui.script.host_out(|s| ui.host.death_world_enter_here(s));
            ui.script.host_out(|s| {
                super::host::trigger_tutorial(s, &self.shared, super::tutorial::id::WELCOME);
                super::host::trigger_tutorial(s, &self.shared, super::tutorial::id::QUESTGIVERS);
            });
            ui.script.hosted(&mut ui.host, |s| s.close_world_enter());
            bound
        })
    }
}

/// Extend the existing installed Glue/world/logout fixture at its live-player
/// boundary; no extra socket, GPU scene, account or fixture matrix is created.
#[cfg(test)]
pub(super) fn assert_installed_round_trip(
    session: &mut NativeSession,
    harness: &super::tests::Harness,
    elapsed: &mut std::time::Duration,
) {
    use super::{names::NameCallback, query_cache::Ask};
    use benilla_protocol::SessionEvent;
    use menilla_world::ui::StockUi;
    use std::{rc::Rc, sync::atomic::Ordering, time::Duration};

    #[derive(Default)]
    struct Probe {
        shutdowns: usize,
        cameras: usize,
        replacements: usize,
    }
    impl WorldHost for Probe {
        fn ui_shutdown(&mut self) {
            self.shutdowns += 1;
        }
        fn reload_ui_camera(&mut self, _facing: f32) {
            self.cameras += 1;
        }
        fn ui_reloaded(&mut self, ui: &mut StockUi<ClientHost>) {
            self.replacements += 1;
            ui.script
                .hosted(&mut ui.host, |s| {
                    s.run(
                        "assert(NATIVE_RELOAD_UNSAVED == nil and UIParent ~= nil) \
                 local numberOwner=CreateFrame('Frame') \
                 local numberText=numberOwner:CreateFontString(nil,'ARTWORK') \
                 numberText:SetFontObject(GameFontNormal) \
                 numberText:SetText('1,234.56') assert(numberText:GetText()=='1.234,56') \
                 P14_RELOAD_EVENTS={} \
                 local f=CreateFrame('Frame') \
                 f:RegisterEvent('PLAYER_LOGIN') f:RegisterEvent('PLAYER_ENTERING_WORLD') f:RegisterEvent('UNIT_HEALTH') \
                 f:SetScript('OnEvent',function() \
                   if event~='UNIT_HEALTH' or arg1=='player' then \
                     table.insert(P14_RELOAD_EVENTS,event..':'..UnitHealth('player')..':'..tostring(P14_DIRECT_PACKET_MARK)) end end)",
                    )
                })
                .unwrap();
        }
        fn event(
            &mut self,
            event: &SessionEvent,
            _: &[menilla_session::world::ObjectNotice],
            _: bool,
            ui: Option<&mut StockUi<ClientHost>>,
        ) {
            if matches!(event, SessionEvent::ObjectValues { guid: 0x42, .. }) {
                let ui = ui.unwrap();
                ui.script
                    .hosted(&mut ui.host, |s| {
                        s.run("P14_DIRECT_PACKET_MARK=UnitHealth('player')")
                    })
                    .unwrap();
            }
        }
    }

    // Settle the real source account-data readers before SaveBindings. The
    // fixture state home is isolated by its existing owner, never a player WTF.
    // Its self-player deliberately has NOT_SELECTABLE set by the preceding
    // test. Name the existing selectable peer through its actual server answer
    // so this reload's loud shutdown has a genuine selected target to clear.
    harness
        .events
        .send(SessionEvent::PlayerName {
            guid: 0x43,
            name: "P14ReloadPeer".into(),
            race: 1,
            class: 1,
            gender: 0,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::AccountDataMd5([[0; 16]; 8]))
        .unwrap();
    *elapsed += Duration::from_millis(10);
    let frame = session.pump(*elapsed, 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    harness.commands.try_iter().for_each(drop);
    let objects = session.shared.clone();
    let account = session.account_data.clone();
    let abandon = session.io.login_abandon.load(Ordering::SeqCst);
    let allocation = session.objects().object(0x42).unwrap().allocation;
    let mover = session.objects().mover();
    let old_vm = session.world_ui.as_ref().unwrap().script.session();
    let old_time = session.world_ui.as_ref().unwrap().script.now();
    {
        let shared = session.shared.borrow();
        shared
            .names
            .resolve_player(0xfabc, Ask::Event(&shared.commands));
        shared.names.wait_for_player(0xfabc, NameCallback::UnitName);
    }
    harness.commands.try_iter().for_each(drop);
    let ui = session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |s| s.run_binding(
        "P14_RELOAD_TRACE='' RegisterForSave('P14_RELOAD_TRACE') \
         NATIVE_RELOAD_UNSAVED='old' SetEuropeanNumbers(1) \
         local f=CreateFrame('Frame') \
         for _,e in {'PLAYER_TARGET_CHANGED','PLAYER_LEAVING_WORLD','PLAYER_LOGOUT'} do f:RegisterEvent(e) end \
         f:SetScript('OnEvent',function() \
           P14_RELOAD_TRACE=P14_RELOAD_TRACE..event..':'..UnitHealth('player')..',' end) \
         SetBinding('F12','TOGGLECHARACTER0') SaveBindings(2) \
         TargetByName('P14ReloadPeer',1) assert(UnitName('target')=='P14ReloadPeer') P14_RELOAD_TRACE='' \
         ReloadUI() ReloadUI() NATIVE_AFTER_RELOAD_CALL=UnitHealth('player')",
    )).unwrap();
    assert_eq!(
        ui.script.session(),
        old_vm,
        "ReloadUI never destroys its caller"
    );
    assert_eq!(
        ui.script
            .eval::<u32>("return NATIVE_AFTER_RELOAD_CALL")
            .unwrap(),
        60
    );
    harness.commands.try_iter().for_each(drop);
    // Source dispatch first flushes the PreUpdate reload stamp, before its
    // first direct packet callback. Packet-end health work still reads 55.
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 55)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    let mut probe = Probe::default();
    *elapsed += Duration::from_millis(10);
    let frame = session
        .pump_with_world_host(*elapsed, 0.01, &mut probe)
        .unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert_eq!(
        (probe.shutdowns, probe.cameras, probe.replacements),
        (1, 1, 1)
    );
    assert_eq!(session.state, ClientState::InWorld);
    assert!(session.glue.is_none() && !session.entry_load_pending());
    assert!(Rc::ptr_eq(&objects, &session.shared));
    assert!(Rc::ptr_eq(&account, &session.account_data));
    assert_eq!(
        session.objects().object(0x42).unwrap().allocation,
        allocation
    );
    assert_eq!(session.objects().mover(), mover);
    assert_eq!(session.objects().active_player(), Some(0x42));
    assert_eq!(session.io.login_abandon.load(Ordering::SeqCst), abandon);
    assert!(harness.login.is_empty() && harness.park.is_empty());
    assert!(session
        .shared
        .borrow_mut()
        .names
        .take_player_waits(0xfabc)
        .is_empty());
    assert!(!session
        .account_data
        .borrow()
        .pending(super::account_data::BINDINGS[1]));
    let ui = session.world_ui.as_mut().unwrap();
    assert_ne!(ui.script.session(), old_vm);
    assert!(ui.script.now() >= old_time);
    assert!(ui.errors.is_empty(), "{:?}", ui.errors);
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    assert_eq!(
        ui.script.eval::<String>("return P14_RELOAD_TRACE").unwrap(),
        "PLAYER_TARGET_CHANGED:60,PLAYER_LEAVING_WORLD:60,PLAYER_LOGOUT:60,"
    );
    assert_eq!(
        ui.script
            .eval::<String>("return table.concat(P14_RELOAD_EVENTS, ',')")
            .unwrap(),
        "PLAYER_LOGIN:60:nil,PLAYER_ENTERING_WORLD:60:nil,UNIT_HEALTH:55:55"
    );
    assert_eq!(
        ui.script
            .eval::<String>("return GetBindingAction('F12')")
            .unwrap(),
        "TOGGLECHARACTER0"
    );
    let commands: Vec<_> = harness.commands.try_iter().collect();
    assert!(matches!(
        commands.first(),
        Some(ClientCommand::SetSelection { guid: 0 })
    ));
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(c, ClientCommand::CancelTrade))
            .count(),
        2
    );
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(c, ClientCommand::QueryTime))
            .count(),
        1
    );
    assert!(!commands.iter().any(|c| matches!(
        c,
        ClientCommand::Logout | ClientCommand::ForceLogout | ClientCommand::SetActiveMover { .. }
    )));
    // The following logout belongs to the original fixture. Its test-only
    // observer, like an addon's file scope, must register on the replacement VM.
    ui.script.hosted(&mut ui.host, |s| s.run(
        "for _,v in {'NATIVE_LOGOUT_HEALTH','NATIVE_LEAVE_HEALTH','NATIVE_LAST_PACKET_HEALTH','NATIVE_LOGOUT_NAME'} do RegisterForSave(v) end \
         local f=CreateFrame('Frame') f:RegisterEvent('PLAYER_LOGOUT') f:RegisterEvent('PLAYER_LEAVING_WORLD') \
         f:SetScript('OnEvent',function() \
           if event=='PLAYER_LOGOUT' then NATIVE_LOGOUT_HEALTH=UnitHealth('player') NATIVE_LOGOUT_NAME=UnitName('player') \
           else NATIVE_LEAVE_HEALTH=UnitHealth('player') end end)",
    )).unwrap();
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 60)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    *elapsed += Duration::from_millis(10);
    let frame = session.pump(*elapsed, 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| s.run_binding("ReloadUI()"))
        .unwrap();
    *elapsed += Duration::from_millis(10);
    let frame = session
        .pump_with_world_host(*elapsed, 0.01, &mut probe)
        .unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert!(
        frame.world_events.is_empty(),
        "no synthetic packet admits the reload"
    );
    assert_eq!(
        (probe.shutdowns, probe.cameras, probe.replacements),
        (2, 2, 2)
    );
    let ui = session.world_ui.as_mut().unwrap();
    assert_eq!(
        ui.script
            .eval::<String>("return table.concat(P14_RELOAD_EVENTS, ',')")
            .unwrap(),
        "PLAYER_LOGIN:60:nil,PLAYER_ENTERING_WORLD:60:nil",
        "the common UiDrain also delivers a reload on a packet-free frame"
    );
    ui.script.hosted(&mut ui.host, |s| s.run(
        "for _,v in {'NATIVE_LOGOUT_HEALTH','NATIVE_LEAVE_HEALTH','NATIVE_LAST_PACKET_HEALTH','NATIVE_LOGOUT_NAME'} do RegisterForSave(v) end \
         local f=CreateFrame('Frame') f:RegisterEvent('PLAYER_LOGOUT') f:RegisterEvent('PLAYER_LEAVING_WORLD') \
         f:SetScript('OnEvent',function() \
           if event=='PLAYER_LOGOUT' then NATIVE_LOGOUT_HEALTH=UnitHealth('player') NATIVE_LOGOUT_NAME=UnitName('player') \
           else NATIVE_LEAVE_HEALTH=UnitHealth('player') end end)",
    )).unwrap();
}
