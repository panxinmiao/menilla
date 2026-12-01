//! Pinned631 synchronous action verbs and live action/book reads.
//! The bar, known spells and descriptor inventory remain their source owners;
//! this file only lends their facts at the VM's call and settlement points.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    actions::{
        self,
        live::{ItemReads, ItemView, Live, SpellRead, WeaponIcons},
        ActionDebt, UseRoute,
    },
    casting_inventory::{
        self,
        walk::{find_item, ItemSearch},
    },
    host::{self, HostAction},
    query_cache::Ask,
    selection::host::SelectionVm,
    spell_facts::ActualFacts,
    ClientHost,
};
use benilla_protocol::messages::{ActionButton, ItemInfo, ACTION_KIND_ITEM};
use benilla_ui::mlua;
use benilla_ui::script::{
    live::LiveAsk, macro_lines, macro_slot_id, ActionBarCall, ActionState, ActionStateNow,
    CallTail, ScriptCall, ScriptValue, SpellBookState, UiScript,
};
use std::collections::{HashMap, HashSet};

impl ClientHost {
    pub(super) fn spell_read(&self, id: u32, pet: bool, ui_now: f64) -> SpellRead {
        let shared = self.shared.borrow();
        ActualFacts::from_state(&shared).spell_read(
            &self.catalogs,
            &shared.spell_state,
            id,
            pet,
            ui_now,
        )
    }

    fn weapon_icons(&self) -> WeaponIcons {
        let shared = self.shared.borrow();
        let Some(player) = shared
            .objects
            .active_player()
            .and_then(|g| shared.objects.object(g))
        else {
            return WeaponIcons::default();
        };
        let item = |slot, ranged| {
            let guid = player.fields.player_inv_slot(slot)?;
            let entry = shared.objects.object(guid)?.fields.object_entry()?;
            let template = shared.casting_items.template(entry, guid, Ask::Read)?;
            let icon = self
                .catalogs
                .item_displays
                .as_ref()
                .and_then(|c| c.get(template.display_info_id))
                .and_then(|d| d.icon.clone());
            Some((
                if ranged {
                    template.subclass
                } else {
                    template.class
                },
                icon,
            ))
        };
        WeaponIcons {
            main_hand: item(15, false),
            ranged: item(17, true),
        }
    }

    fn with_action_live<R>(&self, run: impl FnOnce(&mut Live<'_>) -> R) -> R {
        let shared = self.shared.borrow();
        let icons = self.weapon_icons();
        let items = ItemView {
            inventory: &shared.casting_items,
            displays: self.catalogs.item_displays.as_ref(),
            commands: &shared.commands,
        };
        let mut read = |id, pet, now| self.spell_read(id, pet, now);
        let mut read_item = |action, entry, template: Option<&ItemInfo>, now| {
            self.item_action_state(action, entry, template, now)
        };
        run(&mut Live {
            actions: &shared.action_state,
            spells: self.catalogs.spells.as_ref(),
            skill_lines: self.catalogs.skill_lines.as_ref(),
            objects: &shared.objects,
            icons: &icons,
            control_lost: shared.objects.control_lost,
            items: Some(&items),
            read_item: Some(&mut read_item),
            read: &mut read,
        })
    }

    pub(super) fn read_action_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        if ask.answer(|q: &benilla_ui::script::SpellCanTargetQuery| {
            let shared = self.shared.borrow();
            Some(
                ActualFacts::from_state(&shared)
                    .with_caster_context(
                        &self.catalogs,
                        true,
                        shared.spell_state.targeting.caster(),
                        |ctx| shared.spell_state.can_target_cursor(q.0, ctx),
                    )
                    .unwrap_or(false),
            )
        }) {
            return true;
        }
        if ask.answer(|q: &benilla_ui::script::CooldownQuery| self.read_action_cooldown(*q)) {
            return true;
        }
        if ask.answer(|_: &benilla_ui::script::ShapeshiftList| {
            Some(self.shared.borrow().action_state.book.forms.clone())
        }) {
            return true;
        }
        if ask.answer(|q: &benilla_ui::script::ShapeshiftForm| {
            let shared = self.shared.borrow();
            let spells = self.catalogs.spells.as_ref()?;
            let Some((id, d)) = shared
                .action_state
                .book
                .forms
                .get(q.0)
                .and_then(|&id| Some((id, spells.catalog.get(id)?)))
            else {
                return Some(None);
            };
            let player = shared
                .objects
                .active_player()
                .and_then(|g| shared.objects.object(g))?;
            let active = match d.shapeshift_form.unwrap_or(0) {
                0 => actions::toggle::active_action_toggle(id, d, &player.fields),
                form => form == u32::from(player.fields.unit_shapeshift_form()),
            };
            let castable = active
                || ActualFacts::from_state(&shared)
                    .spell_read(
                        &self.catalogs,
                        &shared.spell_state,
                        id,
                        false,
                        shared.ui_clock.borrow().reading().ui_now,
                    )
                    .usable
                    .0;
            Some(Some(benilla_ui::script::ShapeshiftFormView {
                spell_id: id,
                texture: if active {
                    d.active_icon.clone().or_else(|| d.icon.clone())
                } else {
                    d.icon.clone()
                },
                name: d.name.clone(),
                active,
                castable,
                cooldown: None,
            }))
        }) {
            return true;
        }
        self.with_action_live(|live| live.answer(ask))
    }

    /// Source spell::cooldowns::live, including the item-copy charge gate.
    /// Records are read only; the UI's original asking leg owns each miss.
    fn read_action_cooldown(
        &self,
        query: benilla_ui::script::CooldownQuery,
    ) -> Option<Option<benilla_ui::script::CooldownTriple>> {
        use benilla_ui::script::CooldownQuery as Q;
        let shared = self.shared.borrow();
        let clock = shared.ui_clock.borrow().reading();
        let now = std::time::Instant::now();
        let catalog = self.catalogs.spells.as_ref().map(|s| &s.catalog);
        let spell = |id| catalog.and_then(|c| c.get(id));
        let item_info = |entry, use_spell: benilla_protocol::messages::ItemUseSpell| {
            shared
                .spell_state
                .cooldowns
                .info_item(
                    use_spell.spell_id,
                    entry,
                    use_spell.category,
                    spell(use_spell.spell_id),
                    now,
                )
                .ui_triple(clock.anchor, clock.ui_now)
        };
        let object = |guid| {
            let fields = &shared.objects.object(guid)?.fields;
            let entry = fields.object_entry()?;
            let Some(template) = shared.casting_items.template(entry, guid, Ask::Read) else {
                return Some(None);
            };
            if template.charges_depleted(fields.item_spell_charges(0).unwrap_or(0)) {
                return Some(None);
            }
            let Some(use_spell) = template.use_spell else {
                return Some(None);
            };
            Some(Some(item_info(entry, use_spell).unwrap_or((0, 0, true))))
        };
        match query {
            Q::Spell(id) => Some(
                shared
                    .spell_state
                    .cooldowns
                    .info(id, 0, spell(id), now)
                    .ui_triple(clock.anchor, clock.ui_now),
            ),
            Q::Item(entry) => Some(
                shared
                    .casting_items
                    .template(entry, 0, Ask::Read)
                    .and_then(|t| t.use_spell)
                    .and_then(|u| item_info(entry, u)),
            ),
            Q::ItemObject(guid) => object(guid),
            Q::Worn(slot) => Some(
                shared
                    .objects
                    .active_player()
                    .and_then(|g| shared.objects.object(g))
                    .and_then(|p| p.fields.player_inv_slot(slot))
                    .filter(|&g| g != 0)
                    .and_then(object)
                    .flatten(),
            ),
            Q::PetSpell(id) => Some(
                shared
                    .spell_state
                    .pet_cooldowns
                    .info(id, 0, spell(id), now)
                    .ui_triple(clock.anchor, clock.ui_now),
            ),
        }
    }

    pub(super) fn bonus_action_bar_offset(&self) -> u8 {
        let shared = self.shared.borrow();
        let form = shared
            .objects
            .active_player()
            .and_then(|g| shared.objects.object(g))
            .map_or(0, |p| p.fields.unit_shapeshift_form());
        self.catalogs
            .spells
            .as_ref()
            .and_then(|s| s.forms.get(&u32::from(form)))
            .map_or(0, |f| f.bonus_bar as u8)
    }

    /// The source item arm of the action-state walk. Its usable count is the
    /// last bar write/recount, never an inventory count taken by this getter.
    fn item_action_state(
        &self,
        action: u32,
        entry: u32,
        template: Option<&ItemInfo>,
        ui_now: f64,
    ) -> Option<ActionState> {
        let shared = self.shared.borrow();
        let facts = ActualFacts::from_state(&shared);
        let player = shared
            .objects
            .active_player()
            .and_then(|g| shared.objects.object(g));
        let use_spell = template.and_then(|t| t.use_spell);
        let mut out = ActionState {
            item: Some(entry),
            no_cooldown_query: use_spell.is_none(),
            equipped: player.is_some_and(|p| {
                find_item(
                    &p.fields,
                    &shared.objects,
                    entry,
                    ItemSearch {
                        equipment_only: true,
                        ..Default::default()
                    },
                )
                .is_some()
            }),
            ..Default::default()
        };
        let count = shared
            .action_state
            .counts
            .get(&action)
            .copied()
            .unwrap_or(0);
        if let Some(use_spell) = use_spell {
            let d = self
                .catalogs
                .spells
                .as_ref()
                .and_then(|s| s.catalog.get(use_spell.spell_id));
            let read = facts.spell_read(
                &self.catalogs,
                &shared.spell_state,
                use_spell.spell_id,
                false,
                ui_now,
            );
            if d.is_some() {
                out.has_range = read.has_range;
                out.in_range = read.in_range;
            }
            out.cooldown = shared
                .spell_state
                .cooldowns
                .info_item(
                    use_spell.spell_id,
                    entry,
                    use_spell.category,
                    d,
                    facts.query_instant(ui_now),
                )
                .ui_triple(facts.clock.anchor, facts.clock.ui_now);
            let category = match use_spell.category {
                0 => d.map_or(0, |d| d.category),
                c => c,
            };
            if player.is_some()
                && count > 0
                && !shared.spell_state.cooldowns.has_on_hold_record(
                    use_spell.spell_id,
                    entry,
                    category,
                )
            {
                (out.usable, out.not_enough_mana) = read.usable;
            }
        } else if player.is_some() && count > 0 {
            out.usable = !shared.objects.control_lost;
        }
        Some(out)
    }

    fn action_state_at(&self, script: &UiScript, action: u32) -> Option<ActionState> {
        let (button, record) = {
            let shared = self.shared.borrow();
            let button = *shared.action_state.slots.button(action)?;
            let record =
                macro_slot_id(button.kind, button.action).map(|id| (id, script.macro_binding(id)));
            if button.kind == ACTION_KIND_ITEM {
                let ask = shared.objects.active_player().is_some()
                    && shared
                        .action_state
                        .counts
                        .get(&action)
                        .copied()
                        .unwrap_or(0)
                        > 0;
                let items = ItemView {
                    inventory: &shared.casting_items,
                    displays: self.catalogs.item_displays.as_ref(),
                    commands: &shared.commands,
                };
                return self.item_action_state(
                    action,
                    button.action,
                    items.template(button.action, ask),
                    script.now(),
                );
            }
            (button, record)
        };
        let _ = button;
        self.with_action_live(|live| {
            live.state(&ActionStateNow {
                action,
                bound: record,
                ui_now: script.now(),
            })
        })
    }

    fn push_action_state(&self, script: &mut UiScript, action: u32, store_pair: bool) {
        let mut state = self.action_state_at(script, action);
        let mut shared = self.shared.borrow_mut();
        if store_pair {
            let pair = state.map_or((false, false), |s| (s.usable, s.not_enough_mana));
            if pair == (false, false) {
                shared.action_state.usable.remove(&action);
            } else {
                shared.action_state.usable.insert(action, pair);
            }
        }
        if let Some(state) = state.as_mut() {
            (state.usable, state.not_enough_mana) = shared
                .action_state
                .usable
                .get(&action)
                .copied()
                .unwrap_or_default();
        }
        drop(shared);
        script.set_action_state(action, state);
    }

    fn mirror_action(
        &self,
        script: &mut UiScript,
        action: u32,
        word: Option<ActionButton>,
        recount: bool,
    ) {
        if !(1..=120).contains(&action) {
            return;
        }
        {
            let mut shared = self.shared.borrow_mut();
            let slot = (action - 1) as u8;
            if let Some(word) = word {
                shared.action_state.slots.buttons.insert(slot, word);
            } else {
                shared.action_state.slots.buttons.remove(&slot);
            }
        }
        if recount {
            if let Some(button) = word.filter(|b| b.kind == ACTION_KIND_ITEM) {
                let count = self.action_item_count(button.action);
                self.shared
                    .borrow_mut()
                    .action_state
                    .counts
                    .insert(action, count);
            }
        }
        let slot = word.map(|b| self.with_action_live(|live| live.mirror(b)));
        script.set_action(action, slot);
        self.push_action_state(script, action, true);
    }

    fn action_item_count(&self, entry: u32) -> u32 {
        let shared = self.shared.borrow();
        shared
            .objects
            .active_player()
            .and_then(|g| shared.objects.object(g))
            .map_or(0, |p| {
                casting_inventory::action_count(
                    &p.fields,
                    &shared.objects,
                    entry,
                    shared.casting_items.template(entry, 0, Ask::Read),
                )
            })
    }

    /// NotifySpellSlots (0x4e5de0) recomputes the affected slots before signalling them.
    pub(super) fn notify_aura_spell_slots(&mut self, script: &mut UiScript, spell: u32) {
        for action in 1..=120 {
            // Resolve each slot when reached because an earlier handler can rewrite it.
            let binding = {
                let shared = self.shared.borrow();
                let items = ItemView {
                    inventory: &shared.casting_items,
                    displays: self.catalogs.item_displays.as_ref(),
                    commands: &shared.commands,
                };
                shared
                    .action_state
                    .slots
                    .button(action)
                    .and_then(|button| actions::live::slot_spell(button, script, &items))
            };
            if binding != Some((spell, false)) {
                continue;
            }
            self.push_action_state(script, action, true);
            script.fire_event(
                "ACTIONBAR_SLOT_CHANGED",
                vec![ScriptValue::Int(i64::from(action))],
            );
            script.signal_point(self);
        }
    }

    /// The real record callback and item count/durability field owner call
    /// this only for the entry their source recount just reached.
    pub(super) fn recount_action_entry(&mut self, script: &mut UiScript, entry: u32) {
        let count = self.action_item_count(entry);
        for action in 1..=120 {
            // Each listener may rewrite a later slot before its turn.
            let word = self
                .shared
                .borrow()
                .action_state
                .slots
                .button(action)
                .filter(|b| b.kind == ACTION_KIND_ITEM && b.action == entry)
                .copied();
            let Some(word) = word else {
                continue;
            };
            self.shared
                .borrow_mut()
                .action_state
                .counts
                .insert(action, count);
            self.mirror_action(script, action, Some(word), false);
            script.fire_event(
                "ACTIONBAR_SLOT_CHANGED",
                vec![ScriptValue::Int(i64::from(action))],
            );
            script.signal_point(self);
        }
    }

    pub(super) fn refresh_action_usable(&mut self, script: &mut UiScript, include_reactive: bool) {
        let debts = self.action_usable_debts(script, include_reactive);
        self.apply_action_debts_now(script, debts);
    }
    pub(super) fn action_usable_debts(
        &mut self,
        script: &mut UiScript,
        include_reactive: bool,
    ) -> Vec<ActionDebt> {
        let macros = script.macro_bindings();
        let (ids, item_buttons) = {
            let shared = self.shared.borrow();
            let mut ids = HashSet::new();
            for b in shared.action_state.slots.buttons.values() {
                if b.kind == benilla_protocol::messages::ACTION_KIND_SPELL {
                    ids.insert((b.action, false));
                } else if let Some(id) = macro_slot_id(b.kind, b.action) {
                    if let Some(r) = script.macro_binding(id).filter(|r| r.spell > 0) {
                        ids.insert((r.spell as u32, r.pet_book));
                    }
                }
            }
            if include_reactive {
                ids.extend(shared.action_state.reactive.ids().map(|id| (id, false)));
            }
            let items = shared
                .action_state
                .slots
                .buttons
                .values()
                .filter(|b| b.kind == ACTION_KIND_ITEM)
                .copied()
                .collect::<Vec<_>>();
            (ids, items)
        };
        let reads: HashMap<_, _> = ids
            .into_iter()
            .map(|(id, pet)| ((id, pet), self.spell_read(id, pet, script.now()).usable))
            .collect();
        let fresh: HashMap<_, _> = (1..=120)
            .filter_map(|action| {
                self.action_state_at(script, action)
                    .map(|state| (action, state))
            })
            .collect();
        let items: HashMap<_, _> = item_buttons
            .into_iter()
            .map(|b| {
                let action = u32::from(b.slot) + 1;
                let pair = fresh
                    .get(&action)
                    .copied()
                    .map_or((false, false), |s| (s.usable, s.not_enough_mana));
                ((action, b.action), pair)
            })
            .collect();
        let debts = {
            let mut shared = self.shared.borrow_mut();
            let lost = shared.objects.control_lost;
            shared.action_state.refresh_usable_with_items(
                Some(&macros),
                lost,
                |id, pet| reads.get(&(id, pet)).copied().unwrap_or_default(),
                |action, entry| items.get(&(action, entry)).copied().unwrap_or_default(),
                include_reactive,
            )
        };
        for action in 1..=120 {
            let pair = self
                .shared
                .borrow()
                .action_state
                .usable
                .get(&action)
                .copied()
                .unwrap_or_default();
            let state = fresh.get(&action).copied().map(|mut state| {
                (state.usable, state.not_enough_mana) = pair;
                state
            });
            script.set_action_state(action, state);
        }
        debts
    }

    /// Replacing a VM reseeds its mirrors without resetting the process's book,
    /// words, counts, cached pairs or cooldown clocks and without signals.
    pub(super) fn seed_action_vm(&mut self, script: &mut UiScript) {
        for action in 1..=120 {
            let word = self
                .shared
                .borrow()
                .action_state
                .slots
                .button(action)
                .copied();
            let slot = word.map(|b| self.with_action_live(|live| live.mirror(b)));
            script.set_action(action, slot);
            self.push_action_state(script, action, false);
        }
        self.push_action_book(script);
    }

    fn push_action_book(&self, script: &mut UiScript) {
        let book = self.with_action_live(|live| {
            live.order().map(|order| SpellBookState {
                tabs: order.tabs,
                slots: order
                    .slots
                    .into_iter()
                    .map(|id| live.book_slot(id))
                    .collect(),
            })
        });
        if let Some(book) = book {
            script.set_spellbook(book);
        }
    }

    pub(super) fn apply_action_debts(&mut self, script: &mut UiScript, debts: Vec<ActionDebt>) {
        self.action_debts(script, debts, false);
    }
    pub(super) fn apply_action_debts_now(&mut self, script: &mut UiScript, debts: Vec<ActionDebt>) {
        self.action_debts(script, debts, true);
    }
    fn action_debts(&mut self, script: &mut UiScript, debts: Vec<ActionDebt>, immediate: bool) {
        for debt in debts {
            match debt {
                ActionDebt::Slot { action, word } => self.mirror_action(script, action, word, true),
                ActionDebt::MacroSpell { id, spell } => {
                    // Only an existing VM record is changed; its pet flag stands.
                    if let Some(mut record) = script.macro_binding(id) {
                        record.spell = spell as i32;
                        let mut bindings = script.macro_bindings();
                        bindings.insert(id, record);
                        script.set_macro_bindings(bindings);
                    }
                }
                ActionDebt::Signal { event, args } => {
                    self.push_action_book(script);
                    if immediate {
                        script.fire_event(event, args);
                        script.signal_point(self);
                    } else {
                        script.queue_event(event, args);
                    }
                }
                ActionDebt::Line { key, arg } => {
                    let format = script
                        .lua()
                        .globals()
                        .get::<String>(key)
                        .unwrap_or_default();
                    if format.is_empty() {
                        continue;
                    }
                    let text = script
                        .lua()
                        .globals()
                        .get::<mlua::Table>("string")
                        .and_then(|t| t.get::<mlua::Function>("format"))
                        .and_then(|f| f.call::<String>((format, arg)));
                    if let Ok(text) = text {
                        if immediate {
                            super::chat::system_line(script, &self.shared, text);
                            script.signal_point(self);
                        } else {
                            self.shared.borrow_mut().chat_logs.record_system_text(script, &text);
                            script.queue_event(
                                "CHAT_MSG_SYSTEM",
                                benilla_ui::script::system_chat_args(text),
                            );
                        }
                    }
                }
                ActionDebt::Tutorial(id) => host::trigger_tutorial(script, &self.shared, id),
                ActionDebt::SendFailed(name) => self
                    .shared
                    .borrow_mut()
                    .errors
                    .push(format!("action: {name} send failed")),
                ActionDebt::Unbound(boundary) => self
                    .shared
                    .borrow_mut()
                    .actions
                    .push(HostAction::ActionBoundary(boundary)),
            }
        }
    }

    /// A macro's lines run in the returned tail, after the host is lent again.
    /// Each EXECUTE_CHAT_LINE therefore settles its own /target or /cast before
    /// the next line enters, including when an addon changes the selection.
    pub(super) fn action_call(
        &mut self,
        script: &mut UiScript,
        call: &ScriptCall,
    ) -> Option<CallTail> {
        match call {
            ScriptCall::ActionBar(ActionBarCall::RefreshUsable) => {
                self.refresh_action_usable(script, false)
            }
            ScriptCall::ActionBar(call) => {
                let debts = {
                    let mut shared = self.shared.borrow_mut();
                    let commands = shared.commands.clone();
                    shared.action_state.slots.apply(*call, &commands)
                };
                self.apply_action_debts_now(script, debts);
                match *call {
                    ActionBarCall::Set { id, .. } => {
                        let word = self.shared.borrow().action_state.slots.button(id).copied();
                        self.mirror_action(script, id, word, true);
                    }
                    ActionBarCall::Notify { id } => self.push_action_state(script, id, true),
                    _ => {}
                }
            }
            ScriptCall::UseAction(press) => {
                let route = actions::use_action(&self.shared.borrow().action_state.slots, press);
                match route {
                    UseRoute::Empty => {}
                    UseRoute::Macro(id) => {
                        return Some(Box::new(move |script| {
                            if let Some(body) = script.macros().by_id(id).map(|m| m.body.clone()) {
                                let lines: Vec<_> = macro_lines(&body).map(str::to_owned).collect();
                                for line in lines {
                                    script.fire_event(
                                        "EXECUTE_CHAT_LINE",
                                        vec![ScriptValue::Str(line)],
                                    );
                                }
                            }
                        }))
                    }
                    UseRoute::Item { entry } => {
                        return self
                            .use_action_item_here(script, entry, press.on_self, press.may_cast)
                            .or_else(|| Some(Box::new(|_| {})));
                    }
                    UseRoute::Spell {
                        spell,
                        on_self,
                        may_cast,
                        ..
                    } => {
                        // ui_action::drain::press_slot's Attack word takes only
                        // TryCast's permission and dead rungs, then the real
                        // attack validator/toggle, ahead of range/GCD/requirements.
                        if spell == 6603 {
                            if !may_cast {
                                return Some(Box::new(|_| {}));
                            }
                            let dead = {
                                let shared = self.shared.borrow();
                                let fields = shared
                                    .objects
                                    .active_player()
                                    .and_then(|g| shared.objects.object(g))
                                    .map(|p| &p.fields);
                                fields.is_some_and(|p| p.is_dead_or_ghost())
                                    && self
                                        .catalogs
                                        .spells
                                        .as_ref()
                                        .and_then(|s| s.catalog.get(spell))
                                        .is_none_or(|d| {
                                            d.attributes & benilla_formats::ATTR_CASTABLE_WHILE_DEAD
                                                == 0
                                        })
                            };
                            if dead {
                                // Borrow the same actual source reporter as the
                                // ordinary dead rung (0x13, not ERR_ATTACK_DEAD).
                                self.try_cast_here(script, spell, on_self, may_cast);
                            } else {
                                self.attack_at(script, None, true, may_cast);
                            }
                            return Some(Box::new(|_| {}));
                        }
                        let cancel_aura = {
                            let shared = self.shared.borrow();
                            self.catalogs
                                .spells
                                .as_ref()
                                .and_then(|s| s.catalog.get(spell))
                                .filter(|d| !d.is_melee_auto_attack())
                                .zip(
                                    shared
                                        .objects
                                        .active_player()
                                        .and_then(|g| shared.objects.object(g)),
                                )
                                .is_some_and(|(d, p)| {
                                    actions::toggle::active_action_toggle(spell, d, &p.fields)
                                })
                        };
                        if cancel_aura {
                            let shared = self.shared.borrow();
                            if shared
                                .commands
                                .send(menilla_session::ClientCommand::CancelAura {
                                    spell_id: spell,
                                })
                                .is_err()
                            {
                                drop(shared);
                                self.shared
                                    .borrow_mut()
                                    .errors
                                    .push("action: CancelAura send failed".into());
                            }
                            return Some(Box::new(|_| {}));
                        }
                        let mut mark = self.report_mark();
                        let toggled = {
                            let mut shared = self.shared.borrow_mut();
                            let commands = shared.commands.clone();
                            if shared.spell_state.auto_repeat.0 == Some(spell) {
                                let player = shared.objects.active_player();
                                shared.spell_state.cancel_repeat_on(player, &commands);
                                true
                            } else if shared.spell_state.targeting.spell() == Some(spell) {
                                shared.spell_state.stop_targeting(&commands);
                                true
                            } else {
                                false
                            }
                        };
                        if toggled {
                            super::selection::host::point(self, script, &mut mark);
                        } else {
                            self.try_cast_here(script, spell, on_self, may_cast);
                        }
                    }
                }
            }
            _ => return None,
        }
        Some(Box::new(|_| {}))
    }
}
