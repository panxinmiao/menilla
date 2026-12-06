//! Source action/book live reads and the bar's independently written usable cache.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use benilla_formats::{SkillLineCatalog, SpellDisplay};
use benilla_protocol::{
    messages::{ACTION_KIND_ITEM, ACTION_KIND_SPELL},
    ObjectFields,
};
use benilla_ui::script::{live::LiveAsk, macro_slot_id, *};
use menilla_session::world::ObjectWorld;

/// The concrete source item owner supplies cached templates and the real
/// ItemDisplayInfo icon join. No owner means this family cannot answer.
pub(crate) trait ItemReads {
    fn template(&self, entry: u32, ask: bool) -> Option<&benilla_protocol::messages::ItemInfo>;
    fn icon(&self, display: u32) -> Option<String>;
}
pub(crate) struct ItemView<'a> {
    pub(crate) inventory: &'a super::super::casting_inventory::CastingInventory,
    pub(crate) displays: Option<&'a benilla_formats::ItemDisplayCatalog>,
    pub(crate) commands: &'a crossbeam_channel::Sender<menilla_session::ClientCommand>,
}
impl ItemReads for ItemView<'_> {
    fn template(&self, entry: u32, ask: bool) -> Option<&benilla_protocol::messages::ItemInfo> {
        let record = self.inventory.template(
            entry,
            0,
            if ask {
                super::super::query_cache::Ask::Event(self.commands)
            } else {
                super::super::query_cache::Ask::Read
            },
        );
        if ask && record.is_none() {
            self.inventory.wait_once(
                entry,
                super::super::casting_inventory::InventoryWait::ActionSlots,
            );
        }
        record
    }
    fn icon(&self, display: u32) -> Option<String> {
        self.displays?.get(display)?.icon.clone()
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SpellRead {
    pub(crate) usable: (bool, bool),
    pub(crate) has_range: bool,
    pub(crate) in_range: Option<bool>,
    pub(crate) cooldown: Option<(i64, u32, bool)>,
}
/// Actual current equipment records, not a second inventory. Missing records
/// retain the source's unarmed/own-spell icon fallback.
#[derive(Default)]
pub(crate) struct WeaponIcons {
    pub(crate) main_hand: Option<(u32, Option<String>)>,
    pub(crate) ranged: Option<(u32, Option<String>)>,
}
pub(crate) fn melee_icon(player: &ObjectFields, spells: &Spells, icons: &WeaponIcons) -> String {
    let form = player.unit_shapeshift_form();
    if let Some(icon) = spells
        .forms
        .get(&u32::from(form))
        .filter(|_| form != 0)
        .and_then(|row| row.attack_icon.clone())
    {
        return icon;
    }
    if player.unit_flags() & 0x0020_0000 != 0
        && icons
            .main_hand
            .as_ref()
            .is_some_and(|(class, _)| *class == 2)
    {
        return "Interface\\Buttons\\Spell-Reset".into();
    }
    icons
        .main_hand
        .as_ref()
        .and_then(|(_, icon)| icon.clone())
        .unwrap_or_else(|| "Interface\\Buttons\\Spell-Reset".into())
}
fn weapon_icon(
    d: &SpellDisplay,
    player: Option<&ObjectFields>,
    spells: &Spells,
    icons: &WeaponIcons,
) -> Option<String> {
    let player = player?;
    if d.is_melee_auto_attack() {
        Some(melee_icon(player, spells, icons))
    } else if d.ranged_icon_substitution() {
        icons
            .ranged
            .as_ref()
            .filter(|(subclass, _)| *subclass != 16)
            .and_then(|(_, icon)| icon.clone())
    } else {
        None
    }
}
pub(crate) fn spell_icon(
    id: u32,
    spells: &Spells,
    player: Option<&ObjectFields>,
    icons: &WeaponIcons,
    bar: bool,
) -> Option<String> {
    let d = spells.catalog.get(id)?;
    weapon_icon(d, player, spells, icons)
        .or_else(|| {
            if bar {
                player
                    .filter(|p| toggle::active_action_toggle(id, d, p))
                    .and_then(|_| d.active_icon.clone())
            } else {
                None
            }
        })
        .or_else(|| d.icon.clone())
}

#[derive(Clone, Copy)]
enum Resolved {
    Spell(u32, bool),
    Bare,
    Missing,
    Unresolved,
    Item(u32),
    Other,
}
fn resolve(button: &ActionButton, record: Option<MacroBinding>) -> Resolved {
    if macro_slot_id(button.kind, button.action).is_some() {
        return match record {
            Some(r) if r.spell > 0 => Resolved::Spell(r.spell as u32, r.pet_book),
            Some(r) if r.spell == 0 => Resolved::Bare,
            Some(_) => Resolved::Unresolved,
            None => Resolved::Missing,
        };
    }
    match button.kind {
        ACTION_KIND_SPELL => Resolved::Spell(button.action, false),
        ACTION_KIND_ITEM => Resolved::Item(button.action),
        _ => Resolved::Other,
    }
}
/// GetActionSlotSpell reads the current word and the bar's item or macro record.
pub(crate) fn slot_spell(
    button: &ActionButton,
    script: &UiScript,
    items: &impl ItemReads,
) -> Option<(u32, bool)> {
    if button.kind == ACTION_KIND_ITEM {
        return items
            .template(button.action, true)?
            .use_spell
            .map(|spell| (spell.spell_id, false));
    }
    let macro_binding = macro_slot_id(button.kind, button.action).and_then(|id| {
        script.macros().by_id(id)?;
        script.macro_binding(id)
    });
    match resolve(button, macro_binding) {
        Resolved::Spell(id, pet_book) => Some((id, pet_book)),
        _ => None,
    }
}

fn pair(
    button: &ActionButton,
    record: Option<MacroBinding>,
    control_lost: bool,
    read: &mut impl FnMut(u32, bool) -> (bool, bool),
) -> (bool, bool) {
    match resolve(button, record) {
        Resolved::Spell(id, pet) => read(id, pet),
        Resolved::Bare => (!control_lost, false),
        _ => (false, false),
    }
}
impl Actions {
    #[cfg(test)]
    pub(crate) fn slot_written(
        &mut self,
        action: u32,
        record: Option<MacroBinding>,
        control_lost: bool,
        mut read: impl FnMut(u32, bool) -> (bool, bool),
    ) {
        if !(1..=120).contains(&action) {
            return;
        }
        let pair = self
            .slots
            .button(action)
            .map_or((false, false), |b| pair(b, record, control_lost, &mut read));
        if pair == (false, false) {
            self.usable.remove(&action);
        } else {
            self.usable.insert(action, pair);
        }
    }
    /// Source 0x4b31c0: bar cache first, reactive list second, spell usable signal
    /// last. The cache-only 0x4e5c00 path never rechecks the reactive list.
    #[cfg(test)]
    pub(crate) fn refresh_usable(
        &mut self,
        macros: Option<&HashMap<u32, MacroBinding>>,
        control_lost: bool,
        read: impl FnMut(u32, bool) -> (bool, bool),
        include_reactive: bool,
    ) -> Vec<ActionDebt> {
        self.refresh_usable_with_items(
            macros,
            control_lost,
            read,
            |_, _| (false, false),
            include_reactive,
        )
    }
    /// The same source pass, with the actual item's count/cache/cooldown owner.
    pub(crate) fn refresh_usable_with_items(
        &mut self,
        macros: Option<&HashMap<u32, MacroBinding>>,
        control_lost: bool,
        mut read: impl FnMut(u32, bool) -> (bool, bool),
        mut read_item: impl FnMut(u32, u32) -> (bool, bool),
        include_reactive: bool,
    ) -> Vec<ActionDebt> {
        let mut fresh = HashMap::new();
        for (&slot, button) in &self.slots.buttons {
            let record =
                macro_slot_id(button.kind, button.action).and_then(|id| macros?.get(&id).copied());
            let pair = if button.kind == ACTION_KIND_ITEM {
                read_item(u32::from(slot) + 1, button.action)
            } else {
                pair(button, record, control_lost, &mut read)
            };
            if pair != (false, false) {
                fresh.insert(u32::from(slot) + 1, pair);
            }
        }
        let changed = std::mem::replace(&mut self.usable, fresh) != self.usable;
        let mut out = Vec::new();
        if changed {
            out.push(signal("ACTIONBAR_UPDATE_USABLE"));
        }
        if include_reactive {
            for name in self.reactive.refresh(|id| read(id, false).0) {
                out.push(ActionDebt::Signal {
                    event: "COMBAT_TEXT_UPDATE",
                    args: vec![
                        ScriptValue::Str("SPELL_ACTIVE".into()),
                        ScriptValue::Str(name),
                    ],
                });
            }
            out.push(signal("SPELL_UPDATE_USABLE"));
        }
        out
    }
}

/// All records are borrowed at the call. `read` is the actual spell runtime's
/// state/range/cooldown walk; this module does not manufacture a cast verdict.
pub(crate) struct Live<'a> {
    pub(crate) actions: &'a Actions,
    pub(crate) spells: Option<&'a Spells>,
    pub(crate) skill_lines: Option<&'a SkillLineCatalog>,
    pub(crate) objects: &'a ObjectWorld,
    pub(crate) icons: &'a WeaponIcons,
    pub(crate) control_lost: bool,
    pub(crate) items: Option<&'a dyn ItemReads>,
    pub(crate) read_item: Option<
        &'a mut dyn FnMut(
            u32,
            u32,
            Option<&benilla_protocol::messages::ItemInfo>,
            f64,
        ) -> Option<ActionState>,
    >,
    pub(crate) read: &'a mut dyn FnMut(u32, bool, f64) -> SpellRead,
}
impl Live<'_> {
    fn player(&self) -> Option<&ObjectFields> {
        self.objects
            .active_player()
            .and_then(|g| self.objects.object(g))
            .map(|o| &o.fields)
    }
    pub(crate) fn order(&self) -> Option<book::BookOrder> {
        let spells = self.spells?;
        let (race, class) = self.player().map_or((0, 0), |p| {
            (p.unit_race().unwrap_or(0), p.unit_class().unwrap_or(0))
        });
        Some(book::book_order(
            &self.actions.book.spells,
            &spells.catalog,
            self.skill_lines,
            race,
            class,
        ))
    }
    pub(crate) fn book_slot(&self, id: u32) -> SpellSlotView {
        let Some(spells) = self.spells else {
            return SpellSlotView {
                spell_id: id,
                ..Default::default()
            };
        };
        let mut slot = book::slot_view(
            id,
            &spells.catalog,
            || {
                spells
                    .catalog
                    .get(id)
                    .and_then(|d| weapon_icon(d, self.player(), spells, self.icons))
            },
            || {
                spells
                    .catalog
                    .get(id)
                    .and_then(|d| weapon_icon(d, self.player(), spells, self.icons))
            },
        );
        if let Some(d) = spells.catalog.get(id) {
            let form = self.player().map_or(0, ObjectFields::unit_shapeshift_form);
            slot.current = form != 0 && d.shapeshift_form == Some(u32::from(form));
            if d.is_melee_auto_attack() || d.ranged_icon_substitution() || d.active_icon_id != 0 {
                let face = spell_icon(id, spells, self.player(), self.icons, true);
                if face != slot.texture {
                    slot.bar_texture = Some(face);
                }
            }
        }
        slot
    }
    pub(crate) fn state(&mut self, q: &ActionStateNow) -> Option<ActionState> {
        let button = self.actions.slots.button(q.action)?;
        let record = macro_slot_id(button.kind, button.action).and_then(|id| {
            q.bound
                .filter(|(asked, _)| *asked == id)
                .and_then(|(_, record)| record)
        });
        let mut st = ActionState::default();
        match resolve(button, record) {
            Resolved::Bare => {
                st.usable = !self.control_lost;
                st.no_cooldown_query = true;
            }
            Resolved::Missing => st.no_cooldown_query = true,
            Resolved::Unresolved | Resolved::Other => {}
            Resolved::Item(entry) => {
                let items = self.items?;
                let template = items.template(entry, true);
                // The item adapter must supply its actual count/on-hold/use
                // state. No read adapter means no answer, not a fake grey item.
                let mut state = (self.read_item.as_mut()?)(q.action, entry, template, q.ui_now)?;
                state.item = Some(entry);
                return Some(state);
            }
            Resolved::Spell(id, pet) => {
                let Some(d) = self.spells.and_then(|s| s.catalog.get(id)) else {
                    return Some(st);
                };
                let read = (self.read)(id, pet, q.ui_now);
                st.usable = if !pet && self.player().is_none() {
                    true
                } else {
                    read.usable.0
                };
                st.not_enough_mana = read.usable.1;
                st.cooldown = read.cooldown;
                if pet {
                    st.pet_spell = Some(id);
                } else {
                    st.spell = Some(id);
                    st.form = d.shapeshift_form;
                    st.is_attack = d.is_melee_auto_attack();
                    st.has_range = read.has_range;
                    st.in_range = read.in_range;
                    if d.effects[0] == benilla_formats::SPELL_EFFECT_TRADE_SKILL {
                        let misc = u32::try_from(d.effect_misc_value[0]).unwrap_or(0);
                        st.profession = if misc != 0 {
                            Some(Profession::Craft(misc))
                        } else {
                            let (race, class) = self.player().map_or((0, 0), |p| {
                                (p.unit_race().unwrap_or(0), p.unit_class().unwrap_or(0))
                            });
                            self.skill_lines
                                .and_then(|lines| lines.spell_to_line(id, race, class))
                                .map(Profession::TradeSkill)
                        };
                    }
                }
            }
        }
        Some(st)
    }
    pub(crate) fn mirror(&self, button: ActionButton) -> ActionSlot {
        let item = button.kind == ACTION_KIND_ITEM;
        let template = item
            .then(|| {
                self.items
                    .and_then(|items| items.template(button.action, false))
            })
            .flatten();
        ActionSlot {
            kind: button.kind,
            action: button.action,
            texture: if item {
                self.item_texture(button.action, false)
            } else {
                self.spells
                    .and_then(|s| spell_icon(button.action, s, self.player(), self.icons, true))
            },
            count: self
                .actions
                .counts
                .get(&(u32::from(button.slot) + 1))
                .copied()
                .unwrap_or(0),
            consumable: template.is_some_and(|t| t.is_consumable()),
            use_spell: template.and_then(|t| {
                t.spells
                    .iter()
                    .find(|s| s.spell_id != 0 && s.trigger == 0)
                    .map(|s| s.spell_id)
            }),
            ..Default::default()
        }
    }
    fn item_texture(&self, entry: u32, ask: bool) -> Option<String> {
        let items = self.items?;
        // The fallback is the source 0x5d88b0 arm, reached only through the
        // actual cache owner and its asking record lookup.
        Some(
            items
                .template(entry, ask)
                .and_then(|t| items.icon(t.display_info_id))
                .unwrap_or_else(|| "Interface\\Icons\\INV_Misc_QuestionMark".into()),
        )
    }
    pub(crate) fn answer(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        if ask.answer(|_: &BookTabs| Some(self.order()?.tabs)) {
            return true;
        }
        if ask
            .answer(|q: &BookSlot| Some(self.order()?.slots.get(q.0).map(|&id| self.book_slot(id))))
        {
            return true;
        }
        if ask.answer(|q: &BookSpell| {
            Some(
                self.order()?
                    .slots
                    .contains(&q.0)
                    .then(|| self.book_slot(q.0)),
            )
        }) {
            return true;
        }
        if ask.answer(|_: &BookNow| {
            let order = self.order()?;
            Some(SpellBookState {
                slots: order.slots.iter().map(|&id| self.book_slot(id)).collect(),
                tabs: order.tabs,
            })
        }) {
            return true;
        }
        if ask.answer(|q: &SpellCastUiQuery| Some(self.spells?.catalog.get(q.0).map(|d| d.cast_ui)))
        {
            return true;
        }
        if ask.answer(|q: &ActionStateNow| {
            let item = self
                .actions
                .slots
                .button(q.action)
                .is_some_and(|b| b.kind == ACTION_KIND_ITEM);
            if item {
                self.state(q).map(Some)
            } else {
                Some(self.state(q))
            }
        }) {
            return true;
        }
        if ask.answer(|q: &ActionUsableNow| {
            Some(self.actions.usable.get(&q.0).copied().unwrap_or_default())
        }) {
            return true;
        }
        if ask.answer(|q: &ActionTextureNow| {
            if self
                .actions
                .slots
                .button(q.0)
                .is_some_and(|b| b.kind == ACTION_KIND_ITEM)
                && self.items.is_none()
            {
                return None;
            }
            Some(self.actions.slots.button(q.0).and_then(|b| {
                match b.kind {
                    ACTION_KIND_SPELL => self
                        .spells
                        .and_then(|s| spell_icon(b.action, s, self.player(), self.icons, true)),
                    ACTION_KIND_ITEM => self.item_texture(b.action, true),
                    _ => None,
                }
            }))
        }) {
            return true;
        }
        if ask.answer(|q: &ActionAttackFaceNow| {
            Some(self.spells.and_then(|s| {
                s.catalog
                    .get(q.0)
                    .and_then(|d| weapon_icon(d, self.player(), s, self.icons))
            }))
        }) {
            return true;
        }
        if ask.answer(|q: &ActionCountNow| {
            Some(
                self.actions
                    .slots
                    .button(q.0)
                    .filter(|b| b.kind == ACTION_KIND_ITEM)
                    .and_then(|_| self.actions.counts.get(&q.0).copied())
                    .unwrap_or(0),
            )
        }) {
            return true;
        }
        ask.answer(|q: &ActionConsumableNow| {
            let Some(button) = self
                .actions
                .slots
                .button(q.0)
                .filter(|b| b.kind == ACTION_KIND_ITEM)
            else {
                return Some(false);
            };
            Some(
                self.items?
                    .template(button.action, false)
                    .is_some_and(|t| t.is_consumable()),
            )
        })
    }
}
