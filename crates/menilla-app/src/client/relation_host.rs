//! Ordered field-notice delivery through the actual stock VM and source host.
use super::{
    relation_watch::RelationNotice, NameDebt, NativeSession, SessionFrame, WorldHost,
};
use benilla_ui::script::{
    origin::{self, Origin},
    ScriptValue,
};

pub(super) enum FieldNotice {
    UnitTokenUpdate(u64),
    UnitGone(u64),
    FarSight(super::far_sight::FarSightNotice),
    Death(super::death::Notice),
    Portrait(u64),
    Name(NameDebt),
    Relation(RelationNotice),
    Vital(super::combat_watch::VitalNotice),
    Aura(super::auras::AuraNotice),
    CombatChat(super::chat::combat_events::watch::FieldLine),
    Inventory(super::inventory::Notice),
    BankBagSlots,
    TradePurse,
    PlayerHonor(&'static str),
    Guild(super::guild_host::FieldNotice),
    RecruitmentCascade,
    Merchant(super::merchant::Notice),
    Npc(super::npc_session::FieldEffect),
    TrainerPass,
    Progression(super::talent_host::FieldNotice),
    WorldMapExplored(Vec<u32>),
    QuestLog(super::quest_log::watch::Notice),
}
pub(super) enum PacketNotice {
    /// UI_Init queued this before the frame's inbound packets and feeds.
    UiReload(u64),
    WorldMessage(super::world_messages::WorldMessage),
    Death(super::death::Notice),
    Field(FieldNotice),
    Reputation(super::reputation_host::ReputationNotice),
    Group(super::GroupDebt),
    Selection { guid: u64 },
    Attack(super::AttackDebt),
    Combat(super::combat_lane::CombatNotice),
    Inventory(super::inventory::Notice),
    LootEvent(benilla_protocol::SessionEvent),
    Bank(super::bank_host::Notice),
    Auction(benilla_protocol::SessionEvent),
    Guild(benilla_protocol::SessionEvent),
    PetitionName(u64),
    Battlefield(benilla_protocol::SessionEvent),
    BattlefieldName(u64),
    Stable(super::stable_host::Notice),
    Trade(super::trade_host::Notice),
    PlayerInteraction(super::player_interaction::Notice),
    WorldDialog(super::world_dialog::Notice),
    WorldService(benilla_protocol::SessionEvent),
    Minimap(benilla_protocol::SessionEvent),
    PlayedTime { total: u32, level: u32 },
    Social(super::social_host::Step),
    Merchant(super::merchant::Notice),
    Gossip(benilla_protocol::SessionEvent),
    Mail(benilla_protocol::SessionEvent),
    MailRecord(super::mail_host::Wait, bool),
    ItemText(super::item_text_host::Notice),
    Taxi(benilla_protocol::SessionEvent),
    Binder(benilla_protocol::SessionEvent),
    Respec(super::respec::Question),
    Trainer(benilla_protocol::SessionEvent),
    TrainerPass(usize),
    Professions { trade: bool, craft: bool },
    PetEvent(benilla_protocol::SessionEvent),
    QuestGiver(benilla_protocol::SessionEvent),
}
impl NativeSession {
    pub(super) fn deliver_field_notice(
        &mut self,
        notice: FieldNotice,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) {
        let notice = match notice {
            FieldNotice::UnitTokenUpdate(guid) => {
                if self.objects().object(guid).is_some_and(|unit| unit.is_unit()) {
                    if let Some(ui) = &mut self.world_ui {
                        ui.script.hosted(&mut ui.host, |s| {
                            s.unit_token_flags(guid, benilla_ui::script::TokenChange::Update)
                        });
                    }
                }
                return;
            }
            FieldNotice::UnitGone(guid) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.hosted(&mut ui.host, |s| s.nameplate_unit_gone(guid));
                }
                return;
            }
            FieldNotice::FarSight(notice) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|script| {
                        if notice.follow_ended {
                            ui.host.signal_follow_end(script);
                        }
                        if notice.focus_changed {
                            script.fire_event("PLAYER_FARSIGHT_FOCUS_CHANGED", vec![]);
                            script.signal_point(&mut ui.host);
                        }
                    });
                }
                return;
            }
            FieldNotice::Death(notice) => {
                self.deliver_death_notice(notice);
                return;
            }
            FieldNotice::Portrait(guid) => {
                self.deliver_portrait_updates(&[guid]);
                return;
            }
            FieldNotice::QuestLog(n) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.quest_log_field_here(s, n));
                } else if let super::quest_log::watch::Notice::Accepted(id) = n {
                    super::ClientHost::new(self.shared.clone(), self.catalogs.clone())
                        .quest_accepted_without_vm(id);
                }
                return;
            }
            FieldNotice::Merchant(n) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script
                        .host_out(|s| ui.host.deliver_merchant_notice(s, n));
                }
                return;
            }
            FieldNotice::BankBagSlots => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.hosted(&mut ui.host, |s| {
                        s.fire_event("PLAYERBANKBAGSLOTS_CHANGED", vec![]);
                    });
                }
                return;
            }
            FieldNotice::Guild(notice) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.guild_field_notice(Some(s), notice));
                } else {
                    super::ClientHost::new(self.shared.clone(), self.catalogs.clone())
                        .guild_field_notice(None, notice);
                }
                return;
            }
            FieldNotice::RecruitmentCascade => {
                self.run_guild_recruitment();
                return;
            }
            FieldNotice::PlayerHonor(event) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.hosted(&mut ui.host, |s| {
                        origin::within(Origin::Allowed("field_watch::call"), || {
                            s.fire_event(event, vec![]);
                        });
                    });
                }
                return;
            }
            FieldNotice::TradePurse => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.trade_purse_changed(Some(s)));
                } else {
                    super::ClientHost::new(self.shared.clone(), self.catalogs.clone())
                        .trade_purse_changed(None);
                }
                return;
            }
            FieldNotice::Npc(n) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.npc_field_here(s, n));
                } else {
                    super::ClientHost::new(self.shared.clone(), self.catalogs.clone())
                        .npc_field_without_vm(n);
                }
                return;
            }
            FieldNotice::WorldMapExplored(explored) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.world_map_explored(s, explored));
                }
                return;
            }
            FieldNotice::Progression(notice) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.progression_field_here(s, notice));
                }
                return;
            }
            FieldNotice::TrainerPass => {
                self.trainer_state_passes(1);
                return;
            }
            FieldNotice::Inventory(n) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script
                        .host_out(|s| ui.host.deliver_inventory_notice(s, n));
                }
                return;
            }
            FieldNotice::CombatChat(line) => {
                self.emit_combat_field(line);
                return;
            }
            FieldNotice::Vital(n) => {
                if let super::combat_watch::VitalNotice::Died { guid } = &n {
                    self.emit_death_line(*guid);
                }
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.deliver_vital(s, n));
                } else {
                    use super::combat_watch::VitalNotice;
                    let mut host = super::ClientHost::new(self.shared.clone(), self.catalogs.clone());
                    match n {
                        VitalNotice::Died { guid } => host.npc_died_without_vm(guid),
                        VitalNotice::InputTick { guid } => host.stop_mover_auto_move_here(None, guid, true),
                        VitalNotice::AutoMoveStop { guid } => host.stop_mover_auto_move_here(None, guid, false),
                        _ => {}
                    }
                }
                return;
            }
            FieldNotice::Aura(super::auras::AuraNotice::Watch(watch)) => {
                self.emit_aura_watch(&watch);
                return;
            }
            FieldNotice::Aura(n) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.deliver_aura(s, n));
                }
                return;
            }
            n => n,
        };
        let FieldNotice::Relation(notice) = notice else {
            let FieldNotice::Name(debt) = notice else {
                unreachable!()
            };
            self.deliver_name_debt(debt, bindings, output);
            return;
        };
        match notice {
            RelationNotice::TaxiLanded => {
                if !bindings.cinematic_playing() {
                    self.walk_zone_channels();
                }
            }
            RelationNotice::Colour(guid) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.hosted(&mut ui.host, |s| {
                        super::nameplate_facts::refresh_nameplate_colour_here(
                            s, &self.shared, &self.catalogs, guid,
                        );
                    });
                }
            }
            RelationNotice::Gate(guid) => {
                self.deliver_name_debt(NameDebt::PlateGate { guid }, bindings, output)
            }
            RelationNotice::Tooltip(guid) => {
                self.deliver_name_debt(NameDebt::TooltipUnit { guid }, bindings, output)
            }
            RelationNotice::Tutorial(id) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.hosted(&mut ui.host, |s| {
                        origin::within(Origin::Allowed("field_watch::call"), || {
                            super::host::trigger_tutorial(s, &self.shared, id)
                        })
                    });
                }
            }
            RelationNotice::PetAttack(active) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.hosted(&mut ui.host, |s| {
                        s.fire_event(if active { "PET_ATTACK_START" } else { "PET_ATTACK_STOP" }, vec![]);
                    });
                }
            }
            RelationNotice::PetNameTimestamp(guid) => {
                let renamed = {
                    let mut shared = self.shared.borrow_mut();
                    let super::SharedState { objects, names, commands, .. } = &mut *shared;
                    objects.object(guid).is_some_and(|object| {
                        names.forget_pet(object.fields.unit_pet_number());
                        names.resolve_unit(guid, Some(&object.fields), super::query_cache::Ask::New(commands));
                        objects.active_player().is_some_and(|me| {
                            object.fields.unit_owner(benilla_protocol::OwnerFallback::SummonedBy) == Some(me)
                        })
                    })
                };
                if let Some(ui) = self.world_ui.as_mut().filter(|_| renamed) {
                    ui.script.hosted(&mut ui.host, |s| {
                        s.fire_event("LOCALPLAYER_PET_RENAMED", vec![]);
                    });
                }
            }
            RelationNotice::Signal { guid, event } | RelationNotice::Bridge { guid, event } => {
                let bridge = matches!(notice, RelationNotice::Bridge { .. });
                if let Some(ui) = &mut self.world_ui {
                    ui.script.hosted(&mut ui.host, |s| {
                        origin::within(Origin::Allowed("field_watch::call"), || {
                            if !bridge || s.unit_has_field_watchers(guid) {
                                for token in s.unit_tokens_of(guid) {
                                    s.fire_event(event, vec![ScriptValue::Str(token)]);
                                }
                            }
                        })
                    });
                }
            }
        }
    }
    pub(super) fn seat_selection_lifetime(&mut self) {
        let seated = {
            let shared = self.shared.borrow();
            shared.selection.seated(&shared.objects)
        };
        if let Some(ui) = &mut self.world_ui {
            ui.script.hosted(&mut ui.host, |s| s.seat_selection(seated));
        }
    }
}
