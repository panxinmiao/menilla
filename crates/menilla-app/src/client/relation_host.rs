//! Ordered field-notice delivery through the actual stock VM and source host.
use super::{
    relation_watch::RelationNotice, HostAction, NameDebt, NativeSession, SessionFrame, WorldHost,
};
use benilla_ui::script::{
    origin::{self, Origin},
    ScriptValue,
};

pub(super) enum FieldNotice {
    Name(NameDebt),
    Relation(RelationNotice),
    Vital(super::combat_watch::VitalNotice),
    Aura(super::auras::AuraNotice),
    Inventory(super::inventory::Notice),
}
pub(super) enum PacketNotice {
    Field(FieldNotice),
    Reputation(super::reputation_host::ReputationNotice),
    Group(super::GroupDebt),
    Selection { guid: u64, died: bool },
    Attack(super::AttackDebt),
    Combat(super::combat_lane::CombatNotice),
    Inventory(super::inventory::Notice),
    LootEvent(benilla_protocol::SessionEvent),
}
impl NativeSession {
    pub(super) fn deliver_field_notice(
        &mut self,
        notice: FieldNotice,
        bindings: &mut impl WorldHost,
        output: &mut SessionFrame,
    ) {
        let notice = match notice {
            FieldNotice::Inventory(n) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script
                        .host_out(|s| ui.host.deliver_inventory_notice(s, n));
                }
                return;
            }
            FieldNotice::Vital(n) => {
                if let Some(ui) = &mut self.world_ui {
                    ui.script.host_out(|s| ui.host.deliver_vital(s, n));
                }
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
            RelationNotice::Colour(guid) => self
                .shared
                .borrow_mut()
                .actions
                .push(HostAction::ReactionColour(guid)),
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
