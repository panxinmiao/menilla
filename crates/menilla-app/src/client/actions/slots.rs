//! Pinned631 action-table verbs and spell-handler slot edits.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use benilla_protocol::messages::{ACTION_KIND_ITEM, ACTION_KIND_SPELL};
use benilla_ui::script::{macro_slot_id, ActionBarCall, MacroBinding, ScriptValue};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;

impl ActionSlots {
    pub(crate) fn button(&self, lua_id: u32) -> Option<&ActionButton> {
        let slot = u8::try_from(lua_id.checked_sub(1)?).ok()?;
        self.buttons.get(&slot)
    }
    /// The VM has already mirrored its verb's word. Send then store, ahead of
    /// the VM's own ACTIONBAR_SLOT_CHANGED at return from this call.
    pub(crate) fn apply(
        &mut self,
        call: ActionBarCall,
        commands: &Sender<ClientCommand>,
    ) -> Vec<ActionDebt> {
        let mut out = Vec::new();
        match call {
            ActionBarCall::Toggles(toggles) => {
                if commands
                    .send(ClientCommand::SetActionBarToggles { toggles })
                    .is_err()
                {
                    out.push(ActionDebt::SendFailed("SetActionBarToggles"));
                }
            }
            ActionBarCall::Set { id, packed } => {
                let Ok(slot) = u8::try_from(id.saturating_sub(1)) else {
                    return out;
                };
                if commands
                    .send(ClientCommand::SetActionButton {
                        button: slot,
                        packed,
                    })
                    .is_err()
                {
                    out.push(ActionDebt::SendFailed("SetActionButton"));
                }
                if packed == 0 {
                    self.buttons.remove(&slot);
                } else {
                    self.buttons.insert(
                        slot,
                        ActionButton {
                            slot,
                            kind: (packed >> 24) as u8,
                            action: packed & 0x00ff_ffff,
                        },
                    );
                }
            }
            ActionBarCall::RefreshUsable | ActionBarCall::Notify { .. } => {}
        }
        out
    }
}
fn slot_spell(
    button: &ActionButton,
    macros: Option<&HashMap<u32, MacroBinding>>,
    items: &mut dyn FnMut(u32) -> Option<u32>,
) -> Option<u32> {
    match button.kind {
        ACTION_KIND_SPELL => Some(button.action),
        ACTION_KIND_ITEM => items(button.action),
        kind => u32::try_from(macros?.get(&macro_slot_id(kind, button.action)?)?.spell).ok(),
    }
}
fn write(
    slots: &mut ActionSlots,
    slot: u8,
    word: Option<ActionButton>,
    commands: &Sender<ClientCommand>,
    out: &mut Vec<ActionDebt>,
) {
    let packed = word.map_or(0, |w| w.action | (u32::from(w.kind) << 24));
    match word {
        Some(w) => {
            slots.buttons.insert(slot, w);
        }
        None => {
            slots.buttons.remove(&slot);
        }
    }
    let action = u32::from(slot) + 1;
    out.push(ActionDebt::Slot { action, word });
    if commands
        .send(ClientCommand::SetActionButton {
            button: slot,
            packed,
        })
        .is_err()
    {
        out.push(ActionDebt::SendFailed("SetActionButton"));
    }
    out.push(ActionDebt::Signal {
        event: "ACTIONBAR_SLOT_CHANGED",
        args: vec![ScriptValue::Int(i64::from(action))],
    });
}
pub(crate) fn clear_spell(
    slots: &mut ActionSlots,
    spell: u32,
    macros: Option<&HashMap<u32, MacroBinding>>,
    items: &mut dyn FnMut(u32) -> Option<u32>,
    commands: &Sender<ClientCommand>,
    out: &mut Vec<ActionDebt>,
) {
    let mut cleared: Vec<_> = slots
        .buttons
        .values()
        .filter(|b| slot_spell(b, macros, items) == Some(spell))
        .map(|b| b.slot)
        .collect();
    cleared.sort_unstable();
    for slot in cleared {
        write(slots, slot, None, commands, out);
    }
}
pub(crate) fn replace_spell(
    slots: &mut ActionSlots,
    old: u32,
    new: u32,
    macros: Option<&HashMap<u32, MacroBinding>>,
    items: &mut dyn FnMut(u32) -> Option<u32>,
    commands: &Sender<ClientCommand>,
    out: &mut Vec<ActionDebt>,
) {
    let mut matched: Vec<_> = slots
        .buttons
        .values()
        .filter(|b| slot_spell(b, macros, items) == Some(old))
        .copied()
        .collect();
    matched.sort_unstable_by_key(|b| b.slot);
    for button in matched {
        if button.kind & 0xf0 == ACTION_KIND_SPELL {
            write(slots, button.slot, None, commands, out);
            write(
                slots,
                button.slot,
                Some(ActionButton {
                    slot: button.slot,
                    action: new,
                    kind: ACTION_KIND_SPELL,
                }),
                commands,
                out,
            );
        } else if let Some(id) = macro_slot_id(button.kind, button.action) {
            out.push(ActionDebt::MacroSpell { id, spell: new });
        }
    }
}
