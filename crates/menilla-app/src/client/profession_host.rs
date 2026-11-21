//! Native owners for the pinned TradeSkill and Craft FrameXML windows.
use super::{
    casting_inventory::{InventoryLanded, InventoryWait},
    host::SharedState,
    query_cache::Ask,
    ClientHost,
};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{
    live::LiveAsk, CraftBookQuery, CraftCall, CraftDisplayLineQuery, CraftNameQuery,
    CraftRecipeQuery, ItemCallback, LiveReader, RecordAsk, ScriptCall, TradeSkillBookQuery,
    TradeSkillCall, TradeSkillLineQuery, TradeSkillRecipeQuery, UiScript,
};

mod recipes;
use recipes::Book;

#[derive(Default)]
pub(super) struct Professions {
    trade_line: Option<u32>,
    craft: Option<(u32, u32)>,
}

impl Professions {
    pub(super) fn world_enter(&mut self, script: &mut UiScript) {
        self.craft = None;
        script.reset_crafts_on_world_enter();
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

struct Reader<'a>(&'a ClientHost);

impl LiveReader for Reader<'_> {
    fn read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        self.0.profession_read_live(ask)
    }
}

impl ClientHost {
    pub(super) fn seed_professions(&self, script: &mut UiScript) {
        let shared = self.shared.borrow();
        if let Some(line) = shared.professions.trade_line {
            let name = self
                .catalogs
                .skill_lines
                .as_ref()
                .and_then(|lines| lines.line(line))
                .map_or_else(|| format!("Skill {line}"), |row| row.name.clone());
            script.seed_trade_skill_open(line, name);
        }
    }

    pub(super) fn profession_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        let s = self.shared.borrow();
        let book = || Book::new(&s, &self.catalogs);
        let trade = s.professions.trade_line;
        let craft = s.professions.craft;
        ask.answer(|_: &TradeSkillBookQuery| {
            Some(book().zip(trade).and_then(|(book, line)| book.trade(line)))
        }) || ask.answer(|q: &TradeSkillRecipeQuery| {
            let _ = trade?;
            book()?.trade_row(q.0, false)
        }) || ask.answer(|_: &TradeSkillLineQuery| {
            Some(recipes::line_now(&s, &self.catalogs, trade.unwrap_or(0)))
        }) || ask.answer(|_: &CraftBookQuery| {
            Some(
                book()
                    .zip(craft)
                    .map(|(book, (line, kind))| book.craft(line, kind)),
            )
        }) || ask.answer(|q: &CraftRecipeQuery| {
            book()?.craft_row(q.0, craft.map_or(0, |(_, kind)| kind))
        }) || ask.answer(|q: &CraftNameQuery| {
            let spells = &self.catalogs.spells.as_ref()?.catalog;
            Some(book().and_then(|_| {
                let spell = (*s.action_state.book.effect_slots.get(q.0 as usize)?)?;
                Some(spells.get(spell)?.name.clone())
            }))
        }) || ask
            .answer(|_: &CraftDisplayLineQuery| Some(book().and_then(|book| book.craft_line())))
    }

    pub(super) fn profession_opener(&mut self, script: &mut UiScript, id: u32) -> bool {
        let opener = {
            let s = self.shared.borrow();
            self.catalogs
                .spells
                .as_ref()
                .and_then(|spells| spells.catalog.get(id))
                .filter(|d| d.effects[0] == benilla_formats::SPELL_EFFECT_TRADE_SKILL)
                .map(|d| {
                    (
                        Book::new(&s, &self.catalogs).and_then(|b| b.line_for(id)),
                        d.effect_misc_value[0],
                    )
                })
        };
        let Some((line, kind)) = opener else {
            return false;
        };
        let Some(line) = line else { return true };
        let kind = u32::try_from(kind).unwrap_or_default();
        if kind == 0 {
            if self
                .catalogs
                .skill_lines
                .as_ref()
                .and_then(|l| l.line(line))
                .is_none()
            {
                return true;
            }
            script.trade_skill_cancel_waits();
            let was_open = {
                let mut s = self.shared.borrow_mut();
                let same = s.professions.trade_line == Some(line);
                s.professions.trade_line = (!same).then_some(line);
                same
            };
            if was_open {
                script.set_trade_skill(None);
                self.profession_signal(script, "TRADE_SKILL_CLOSE");
            } else {
                let state =
                    Book::new(&self.shared.borrow(), &self.catalogs).and_then(|b| b.trade(line));
                let (update, show) = script.open_trade_skill(state);
                if update {
                    self.profession_signal(script, "TRADE_SKILL_UPDATE");
                }
                if show {
                    self.profession_signal(script, "TRADE_SKILL_SHOW");
                }
            }
        } else {
            let was_open = {
                let mut s = self.shared.borrow_mut();
                let same = s.professions.craft.is_some_and(|(_, open)| open == kind);
                s.professions.craft = (!same).then_some((line, kind));
                same
            };
            if was_open {
                script.set_craft(None);
                self.profession_signal(script, "CRAFT_CLOSE");
            } else {
                let state =
                    Book::new(&self.shared.borrow(), &self.catalogs).map(|b| b.craft(line, kind));
                if script.open_craft(kind, state) {
                    self.profession_signal(script, "CRAFT_UPDATE");
                }
                self.profession_signal(script, "CRAFT_SHOW");
            }
        }
        true
    }

    pub(super) fn profession_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        match *call {
            ScriptCall::TradeSkill(TradeSkillCall::Do { spell_id, .. })
            | ScriptCall::Craft(CraftCall::Do { spell_id }) => {
                self.try_cast_here(script, spell_id, false, true);
            }
            ScriptCall::TradeSkill(TradeSkillCall::Close) => {
                self.shared.borrow_mut().professions.trade_line = None;
            }
            ScriptCall::Craft(CraftCall::Close) => {
                self.shared.borrow_mut().professions.craft = None;
            }
            ScriptCall::RecordAsk(RecordAsk::Item {
                entry,
                owner,
                callback,
            }) => {
                let kind = match callback {
                    ItemCallback::TradeSkill => InventoryWait::TradeSkill,
                    ItemCallback::Craft => InventoryWait::Craft,
                    _ => return false,
                };
                let s = self.shared.borrow();
                if s.casting_items
                    .template(entry, owner, Ask::Event(&s.commands))
                    .is_none()
                {
                    s.casting_items.wait_for(entry, kind);
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn profession_answer(
        &mut self,
        script: &mut UiScript,
        answer: InventoryLanded,
    ) -> bool {
        match answer.callback {
            InventoryWait::TradeSkill if answer.known => {
                self.rebuild_professions(script, true, false, false)
            }
            InventoryWait::TradeSkillBuild if answer.known => {
                if script.trade_skill_record_landed() {
                    self.rebuild_professions(script, true, false, true);
                }
            }
            InventoryWait::Craft if answer.known => {
                self.rebuild_professions(script, false, true, false)
            }
            InventoryWait::TradeSkill | InventoryWait::TradeSkillBuild | InventoryWait::Craft => {}
            _ => return false,
        }
        true
    }

    pub(super) fn rebuild_professions(
        &mut self,
        script: &mut UiScript,
        trade: bool,
        craft: bool,
        remake: bool,
    ) {
        let (trade, craft) = script.reading(&mut Reader(self), |script| {
            (
                trade && script.rebuild_trade_skill_with(remake, &mut |_| {}),
                craft && script.rebuild_craft(&mut |_| {}),
            )
        });
        if trade {
            self.profession_signal(script, "TRADE_SKILL_UPDATE");
        }
        if craft {
            self.profession_signal(script, "CRAFT_UPDATE");
        }
    }

    pub(super) fn profession_packet(&mut self, script: &mut UiScript, trade: bool, craft: bool) {
        self.rebuild_professions(script, trade, craft, true);
    }

    fn profession_signal(&mut self, script: &mut UiScript, event: &str) {
        script.fire_event(event, vec![]);
        script.signal_point(self);
    }
}

/// Learn tests use the registrar's book; unlearn tests run before its rows disappear.
pub(super) fn book_change(
    s: &SharedState,
    event: &SessionEvent,
    catalogs: &super::ClientCatalogs,
) -> Option<(bool, bool)> {
    match *event {
        SessionEvent::PetSpells(_) => {
            return s.professions.craft.is_some().then_some((false, true))
        }
        SessionEvent::SpellLearned { .. }
        | SessionEvent::SpellRemoved { .. }
        | SessionEvent::SpellSuperceded { .. } => {}
        _ => return None,
    }
    let book = Book::new(s, catalogs)?;
    let changed = match *event {
        SessionEvent::SpellLearned { spell_id } | SessionEvent::SpellRemoved { spell_id } => {
            [spell_id, 0]
        }
        SessionEvent::SpellSuperceded {
            old_spell_id,
            new_spell_id,
        } => [old_spell_id, new_spell_id],
        _ => unreachable!(),
    };
    let trade = s
        .professions
        .trade_line
        .is_some_and(|line| changed.into_iter().any(|id| book.in_trade(id, line)));
    let craft = s
        .professions
        .craft
        .is_some_and(|(_, kind)| changed.into_iter().any(|id| book.in_craft(id, kind)));
    (trade || craft).then_some((trade, craft))
}

#[cfg(test)]
mod tests;
